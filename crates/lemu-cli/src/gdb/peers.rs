//! Who may talk to the machine: one GDB at a time.

use super::packet::{self, Arrival};
use std::{
    io::{self, ErrorKind, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// How long a client waits for the one before, which may be leaving just now.
/// GDB sends a packet again after two seconds without an answer, and would take
/// the answer to the second one for that to its next packet.
const PATIENCE: Duration = Duration::from_secs(1);
const GLANCE: Duration = Duration::from_millis(10);
/// When a client that was refused and says nothing is left alone.
const SILENCE: Duration = Duration::from_secs(10);

const REFUSAL: &[u8] =
    b"E.another GDB is connected to this machine; `detach` or end that one first";

/// Those who connect, while the machine may be running for one of them.
pub struct Peers {
    admitted: Receiver<io::Result<TcpStream>>,
    /// Whether one of them has the machine.
    taken: Arc<AtomicBool>,
}

impl Peers {
    pub fn of(listener: TcpListener) -> Self {
        let taken = Arc::new(AtomicBool::new(false));
        let (sender, admitted) = mpsc::channel();
        let shared = Arc::clone(&taken);
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let (taken, sender) = (Arc::clone(&shared), sender.clone());
                        thread::spawn(move || admit(stream, &taken, &sender));
                    }
                    // Whoever wanted to connect has given up.
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                        ) => {}
                    Err(e) => {
                        let _ = sender.send(Err(e));
                        return;
                    }
                }
            }
        });
        Self { admitted, taken }
    }

    /// The next one that has the machine, until it is [free](Self::free) again.
    /// `None` if nobody came in this time.
    pub fn next(&self, time: Duration) -> Option<io::Result<TcpStream>> {
        self.admitted.recv_timeout(time).ok()
    }

    pub fn free(&self) {
        self.taken.store(false, SeqCst);
    }
}

/// Whether a debugger has connected. It speaks first: an acknowledgement, a packet,
/// or the request to pause. Other programs try ports too, for example to find a web
/// server. This waits for as long as nothing is said.
fn is_debugger(stream: &TcpStream) -> bool {
    let mut first = [0];
    matches!(stream.peek(&mut first), Ok(1)) && matches!(first[0], b'+' | b'-' | b'$' | 0x03)
}

fn admit(stream: TcpStream, taken: &AtomicBool, admitted: &Sender<io::Result<TcpStream>>) {
    if !is_debugger(&stream) {
        return;
    }
    let came = Instant::now();
    while taken.swap(true, SeqCst) {
        if came.elapsed() > PATIENCE {
            // It may have gone in the meantime.
            let _ = refuse(&stream);
            return;
        }
        thread::sleep(GLANCE);
    }
    let _ = admitted.send(Ok(stream));
}

/// Gives the reason as the answer to everything. GDB only warns about the first
/// one, and fails with the text of a later one. If the connection were closed,
/// it would fail with that.
fn refuse(mut stream: &TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(SILENCE))?;
    let input = stream.try_clone()?;
    let (sender, arrivals) = mpsc::channel();
    thread::spawn(move || packet::listen(input, &sender, &AtomicBool::new(false)));
    for arrival in arrivals {
        if let Arrival::Packet(..) = arrival {
            stream.write_all(b"+")?;
            packet::send(stream, REFUSAL)?;
        }
    }
    Ok(())
}
