//! Names of addresses, each in the state of the machine that it belongs to.
//!
//! Processes share addresses, so what an address is called depends on the one
//! that runs. For the state shown a [`View`] knows; for other positions, such as
//! those of callers, their states have to be made first, in the background.

use super::*;
use lemu::{
    Scope, Symbol, Symbols,
    history::{Frame, Recording},
    riscv::float,
};
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Deref,
};

/// A life of a run, a position in it, the hart if it is not the one that goes on
/// there, and an address.
type Place = (u64, u64, Option<u8>, u64);

/// Places that are named at a time, so that the first ones appear soon.
const BATCH: usize = 32;
/// Values below this are taken for numbers, although a program may be there.
pub const SMALL: u64 = 100_000;
/// Names that are kept.
const KEPT: usize = 10_000;

/// A file with names, added to those of the program.
#[derive(Clone)]
pub struct NameFile {
    pub name: String,
    pub bytes: Arc<[u8]>,
    /// Whether it runs in processes. Otherwise its names hold everywhere.
    pub user: bool,
}

impl NameFile {
    pub fn read(path: &Path, user: bool) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(Self {
            name: name.into_owned(),
            bytes: bytes.into(),
            user,
        })
    }

    pub fn add_to(&self, symbols: &mut Symbols) -> Result<(), String> {
        // The system chooses where such a file runs, and only it knows.
        const SHARED: [u8; 2] = [3, 0];
        if self.user && self.bytes.get(16..18) == Some(&SHARED[..]) {
            return Err(format!(
                "{} is position-independent, so its names have no addresses yet",
                self.name
            ));
        }
        let added = match self.user {
            true => symbols.add_program(&self.name, &self.bytes, 0),
            false => symbols.add(&self.bytes, 0),
        };
        added.map_err(|e| format!("{}: {e}", self.name))
    }
}

/// Names for positions other than the one shown.
pub struct Names {
    symbols: Arc<Symbols>,
    known: RefCell<HashMap<Place, Option<String>>>,
    wanted: RefCell<BTreeSet<Place>>,
    progress: RefCell<Option<Arc<Progress>>>,
}

impl Names {
    pub fn new(symbols: Arc<Symbols>) -> Self {
        Self {
            symbols,
            known: RefCell::default(),
            wanted: RefCell::default(),
            progress: RefCell::default(),
        }
    }

    /// What `addr` was called at a position of the run with this `life`, by a hart
    /// or by the one that goes on there. Until that is found out, only the names
    /// that hold everywhere are known.
    pub fn label(&self, life: u64, position: u64, hart: Option<u8>, addr: u64) -> Option<String> {
        if self.symbols.programs().is_empty() {
            return self.symbols.label(addr);
        }
        let place = (life, position, hart, addr);
        if let Some(name) = self.known.borrow().get(&place) {
            return name.clone();
        }
        self.wanted.borrow_mut().insert(place);
        self.symbols.label(addr)
    }

    /// The function that a hart called, without an offset into it.
    pub fn function(&self, life: u64, hart: u8, call: &Frame) -> Option<String> {
        let label = self.label(life, call.entered(), Some(hart), call.func)?;
        let name = label.split('+').next().unwrap_or_default();
        Some(name.to_owned())
    }

    fn has_work(&self) -> bool {
        !self.wanted.borrow().is_empty() && self.progress.borrow().is_none()
    }
}

impl Drop for Names {
    fn drop(&mut self) {
        if let Some(progress) = self.progress.get_mut() {
            progress.cancel();
        }
    }
}

fn find_names<C: Shown>(
    symbols: &Symbols,
    recordings: &HashMap<u64, Recording<C>>,
    places: BTreeSet<Place>,
) -> Vec<(Place, Option<String>)> {
    let mut by_state: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (life, position, hart, addr) in places {
        let addrs = by_state.entry((life, position)).or_default();
        addrs.push((hart, addr));
    }
    let mut found = vec![];
    for ((life, position), addrs) in by_state {
        let state = recordings.get(&life).and_then(|r| r.at(position));
        for (hart, addr) in addrs {
            let name = state.as_ref().and_then(|state| {
                let hart = hart.unwrap_or(state.hart());
                OnHart::new(state, hart).scope(symbols).label(addr)
            });
            found.push(((life, position, hart, addr), name));
        }
    }
    found
}

impl<C: Shown> Studio<C> {
    /// Finds out the names that the last picture lacked.
    pub(super) fn order_names(&mut self, cx: &mut Context<Self>) {
        let Some(w) = &self.workspace else { return };
        let names = w.names.clone();
        if !names.has_work() {
            return;
        }
        if names.known.borrow().len() > KEPT {
            names.known.borrow_mut().clear();
        }
        let all = names.wanted.take();
        let places: BTreeSet<Place> = all.into_iter().take(BATCH).collect();
        let progress = Arc::new(Progress::default());
        *names.progress.borrow_mut() = Some(progress.clone());
        let runs = w.frame.runs.iter();
        let recordings = runs
            .map(|run| (run.life, run.recording.with_progress(progress.clone())))
            .collect();
        let symbols = names.symbols.clone();
        let work = cx.background_spawn(async move { find_names(&symbols, &recordings, places) });
        let names = Rc::downgrade(&names);
        cx.spawn(async move |studio, cx| {
            let found = work.await;
            // Whoever took other names since has no use for these.
            let Some(names) = names.upgrade() else { return };
            *names.progress.borrow_mut() = None;
            names.known.borrow_mut().extend(found);
            studio.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Orders names once everything else was painted and has asked for them.
    pub(super) fn name_watcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<C> {
        let studio = cx.weak_entity();
        let names = self.workspace.as_ref().map(|w| w.names.clone());
        let paint = move |_, (), _: &mut Window, cx: &mut App| {
            if names.is_some_and(|names| names.has_work()) {
                cx.defer(move |cx| {
                    studio.update(cx, |this, cx| this.order_names(cx)).ok();
                });
            }
        };
        canvas(|_, _, _| (), paint).absolute()
    }
}

/// A workspace together with the names that count in the state shown. Making
/// one is free, but it compares programs with memory once, so one should serve a
/// whole panel.
pub struct View<'a, C: Shown> {
    w: &'a Workspace<C>,
    pub scope: Scope<'a, C>,
    /// How far a kernel is moved from where it is in memory to where it runs.
    moves: OnceCell<BTreeSet<u64>>,
}

impl<C: Shown> Deref for View<'_, C> {
    type Target = Workspace<C>;

    fn deref(&self) -> &Workspace<C> {
        self.w
    }
}

impl<'a, C: Shown> View<'a, C> {
    pub fn new(w: &'a Workspace<C>) -> Self {
        let scope = w.on_hart().scope(&w.symbols);
        let moves = OnceCell::new();
        Self { w, scope, moves }
    }

    /// Where the code of a kernel sees a place in memory, if that is somewhere
    /// else and has names.
    pub fn seen_at(&self, place: u64) -> u64 {
        let state = self.on_hart();
        let moves = self.moves.get_or_init(|| {
            let code = self.symbols.code().iter();
            code.filter_map(|range| Some(range.start.wrapping_sub(state.translate(range.start)?)))
                .filter(|&by| by != 0)
                .collect()
        });
        let mut candidates = moves.iter().map(|by| place.wrapping_add(*by));
        candidates
            .find(|&addr| {
                self.symbols.object_at(addr).is_some() && state.translate(addr) == Some(place)
            })
            .unwrap_or(place)
    }

    pub fn function_at(&self, addr: u64) -> Option<&'a Symbol> {
        self.scope.function_at(addr)
    }

    /// The name of an address, or the address.
    pub fn label(&self, addr: u64) -> String {
        self.or_address(self.scope.label(addr), addr)
    }

    fn or_address(&self, name: Option<String>, addr: u64) -> String {
        name.unwrap_or_else(|| format!("0x{}", self.address(addr)))
    }

    /// The name that an address had at another position of the present run, for the
    /// hart that goes on there.
    pub fn label_at(&self, position: u64, addr: u64) -> String {
        if position == self.state().position() && self.is_next() {
            return self.label(addr);
        }
        let name = self.names.label(self.run().life, position, None, addr);
        self.or_address(name, addr)
    }

    /// The value of a location: numbers for floating point, and else as
    /// [`readable`](Self::readable).
    pub fn shown(&self, location: Location, value: u64) -> String {
        match self.is_float(location) {
            true => float::text(value),
            false => self.readable(value),
        }
    }

    /// The value as it can be typed again: an address as a number.
    pub fn digits(&self, location: Location, value: u64) -> String {
        match self.is_float(location) {
            true => float::text(value),
            false => readable(value, |_| None),
        }
    }

    /// The same at another position of some run.
    pub fn shown_at(&self, life: u64, position: u64, location: Location, value: u64) -> String {
        let hart = match location {
            Location::Register { hart, .. } | Location::Control { hart, .. } => Some(hart),
            Location::Memory { .. } => None,
        };
        let label = |value| self.names.label(life, position, hart, value);
        match self.is_float(location) {
            true => float::text(value),
            false => readable(value, label),
        }
    }

    /// Small values in decimal, addresses by name, the rest in hexadecimal.
    pub fn readable(&self, value: u64) -> String {
        readable(value, |value| self.scope.label(value))
    }

    /// What a word means, when that is not obvious from the digits.
    pub fn annotation(&self, value: u64) -> String {
        let shift = 64 - 8 * u32::from(self.isa.word);
        let signed = (value << shift) as i64 >> shift;
        if value < 10 {
            // Programs may begin at zero, but these are hardly addresses.
            String::new()
        } else if (10..SMALL).contains(&value) || (-100_000..0).contains(&signed) {
            signed.to_string()
        } else {
            self.scope.label(value).unwrap_or_default()
        }
    }

    /// What belongs to another hart than the one looked at says to which.
    pub fn name(&self, location: Location) -> String {
        let of = |hart: u8, name: String| match hart == self.hart() {
            true => name,
            false => format!("hart {hart} {name}"),
        };
        match location {
            Location::Register { hart, index } => {
                of(hart, self.isa.registers[usize::from(index)].into())
            }
            Location::Control {
                hart,
                index: number,
            } => {
                let controls = self.state().controls();
                let found = controls.into_iter().find(|(n, _)| *n == number);
                let name = found.map_or(format!("control {number:#x}"), |(_, name)| name);
                of(hart, name)
            }
            Location::Memory { addr, .. } => match self.scope.label(self.seen_at(addr)) {
                Some(name) => name,
                None => self.label(addr),
            },
        }
    }

    /// What a location is called after the program's address for it, if `step`
    /// used it.
    pub fn name_in(&self, position: u64, step: Option<&Step>, location: Location) -> String {
        let used = step.and_then(|step| {
            let accesses = step.accesses.iter();
            let of = |access: &&lemu::Access| {
                matches!(location, Location::Memory { addr, .. } if addr == access.addr)
            };
            accesses.rev().find(of).map(|access| access.virt)
        });
        match used {
            Some(addr) => self.label_at(position, addr),
            None => self.name(location),
        }
    }

    pub fn line_at(&self, addr: u64) -> Option<Line> {
        line(self.on_hart(), addr, |to| self.scope.label(to))
    }

    /// What a branch was made to try.
    pub fn describe(&self, change: &Change) -> String {
        match change {
            Change::Answer(value) => format!("input {}", self.readable(*value)),
            Change::Edit(Edit::Register { hart, index, value }) => {
                let register = Location::Register {
                    hart: *hart,
                    index: *index,
                };
                let value = self.shown(register, *value);
                format!("{} = {value}", self.name(register))
            }
            Change::Edit(Edit::Control {
                hart,
                index: number,
                value,
            }) => {
                let name = self.name(Location::Control {
                    hart: *hart,
                    index: *number,
                });
                format!("{name} = {}", self.readable(*value))
            }
            Change::Edit(Edit::Pc { hart, value: pc }) if *hart != self.hart() => {
                format!("hart {hart} continued at {}", self.label(*pc))
            }
            Change::Edit(Edit::Pc { value: pc, .. }) => {
                format!("continued at {}", self.label(*pc))
            }
            Change::Edit(Edit::Memory { addr, bytes }) => {
                let mut value = [0; 8];
                let len = bytes.len().min(8);
                value[..len].copy_from_slice(&bytes[..len]);
                let value = self.readable(u64::from_le_bytes(value));
                format!("{} = {value}", self.label(*addr))
            }
        }
    }
}

fn readable(value: u64, label: impl Fn(u64) -> Option<String>) -> String {
    if value < SMALL {
        return value.to_string();
    }
    label(value).unwrap_or_else(|| format!("{value:#x}"))
}
