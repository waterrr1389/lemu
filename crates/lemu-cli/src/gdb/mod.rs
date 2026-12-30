//! `lemu gdb`: a machine for GDB to debug, by its remote protocol.

mod aarch64;
mod calls;
mod conditions;
mod memory;
mod monitor;
mod packet;
mod peers;
mod registers;
mod server;

use crate::{
    exit,
    load::{self, Loaded},
    run::{Console, ConsoleOptions},
    terminal,
};
use clap::Args;
use packet::Arrival;
use peers::Peers;
use registers::Remote;
use server::{After, Server};
use std::{
    io,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::Duration,
};

/// Let GDB debug a program, which it finds stopped at the start
///
/// The terminal is the console of the program, as with `lemu run`; Ctrl+C there
/// ends everything. GDB connects with `target remote :PORT`, one at a time. When
/// it leaves, the machine stays where it is, for the next one, even after `kill`.
/// `monitor quit` in GDB ends it. `monitor help` lists what LeMU can do besides,
/// such as `monitor origin a0`. Each hart is a thread.
#[derive(Args)]
#[command(after_help = format!("{}\nExamples:
  lemu gdb prog.elf
  riscv64-linux-gnu-gdb prog.elf -ex 'target remote :1234'
  gdb-multiarch prog.elf -ex 'target remote :1234'", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    #[command(flatten)]
    harts: load::Harts,
    /// Where to wait for GDB on this computer; 0 chooses a free port
    #[arg(long, value_name = "PORT", default_value_t = 1234)]
    port: u16,
}

/// How often a wait looks whether the process should end.
const GLANCE: Duration = Duration::from_millis(50);

pub fn run(options: &Options) -> Result<ExitCode, String> {
    match load::load(&options.load, options.harts.get()?, None)? {
        load::Any::Riscv(loaded) => serve(options, loaded),
        load::Any::Aarch64(loaded) => serve(options, loaded),
    }
}

fn serve<C: Remote>(options: &Options, mut loaded: Loaded<C>) -> Result<ExitCode, String> {
    // What a saved execution has printed is not news.
    loaded.run.take_output();
    let console = Console::new(&ConsoleOptions::default(), &mut loaded.run)?;
    let ended = Arc::clone(&console.interrupted);
    let interrupted = terminal::interruption_or_end();
    let mut server = Server::new(loaded, console, Arc::clone(&interrupted))?;

    let refused = |e: io::Error| format!("cannot wait on port {}: {e}", options.port);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port)).map_err(refused)?;
    let port = listener.local_addr().map_err(refused)?.port();
    let peers = Peers::of(listener);
    loop {
        if !ended.load(Relaxed) {
            eprintln!("Waiting for gdb on 127.0.0.1:{port}");
        }
        let stream = loop {
            if ended.load(Relaxed) {
                return Ok(ExitCode::from(exit::INTERRUPTED));
            }
            if let Some(peer) = peers.next(GLANCE) {
                break peer.map_err(refused)?;
            }
        };
        // A connection that fails is one that has ended.
        let after = connected(stream, &mut server, &interrupted, &ended);
        server.forget_client();
        // Nobody may have asked for that: GDB kills when it connects again, and VS
        // Code when a session is stopped. It is no reason to lose the recording.
        if matches!(after, Ok(After::Killed)) {
            eprintln!(
                "lemu: GDB has killed the program, but the machine is kept with its past; \
                 `monitor quit` in GDB or Ctrl+C here ends it"
            );
        }
        if matches!(after, Ok(After::End)) {
            return Ok(ExitCode::SUCCESS);
        }
        peers.free();
    }
}

/// Answers one GDB until it leaves.
fn connected<C: Remote>(
    stream: TcpStream,
    server: &mut Server<C>,
    interrupted: &Arc<AtomicBool>,
    ended: &AtomicBool,
) -> io::Result<After> {
    stream.set_nodelay(true)?;
    let input = stream.try_clone()?;
    let (sender, arrivals) = mpsc::channel();
    let flag = Arc::clone(interrupted);
    interrupted.store(false, Relaxed);
    let reader = std::thread::spawn(move || packet::listen(input, &sender, &flag));
    let after = converse(&stream, &arrivals, server, ended);
    // The reader interrupts when it ends, which must not reach the next client.
    let _ = stream.shutdown(Shutdown::Both);
    let _ = reader.join();
    after
}

fn converse<C: Remote>(
    mut stream: &TcpStream,
    arrivals: &Receiver<Arrival>,
    server: &mut Server<C>,
    ended: &AtomicBool,
) -> io::Result<After> {
    use io::Write;
    let mut acknowledge = true;
    let mut last = vec![];
    loop {
        if ended.load(Relaxed) {
            return Ok(After::Close);
        }
        let data = match arrivals.recv_timeout(GLANCE) {
            Ok(Arrival::Packet(data, true)) => data,
            Ok(Arrival::Packet(..)) if acknowledge => {
                stream.write_all(b"-")?;
                continue;
            }
            // Without acknowledgements, nobody would send it again.
            Ok(Arrival::Packet(data, _)) => data,
            Ok(Arrival::Again) => {
                if acknowledge && !last.is_empty() {
                    packet::send(stream, &last)?;
                }
                continue;
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Ok(After::Close),
        };
        // The reader may have taken back the interrupt that came with this.
        if ended.load(Relaxed) {
            return Ok(After::Close);
        }
        if acknowledge {
            stream.write_all(b"+")?;
        }
        if data == b"QStartNoAckMode" {
            packet::send(stream, b"OK")?;
            acknowledge = false;
            continue;
        }
        let mut sent = Ok(());
        let after = server.answer(&data, &mut |reply| {
            last = reply.into();
            if sent.is_ok() {
                sent = packet::send(stream, reply);
            }
        });
        sent?;
        if !matches!(after, After::Listen) {
            return Ok(after);
        }
    }
}
