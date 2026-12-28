//! `lemu gdb`: a machine for GDB to debug, by its remote protocol.

mod memory;
mod packet;
mod peers;
mod registers;
mod server;

use crate::{exit, load, terminal};
use clap::Args;
use packet::Arrival;
use peers::Peers;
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

/// Let GDB look at a program that is stopped at the start
///
/// GDB connects with `target remote :PORT`, one at a time. When it leaves, the
/// machine stays where it is, for the next one, even after `kill`.
#[derive(Args)]
#[command(after_help = format!("{}\nExamples:
  lemu gdb prog.elf
  riscv64-linux-gnu-gdb prog.elf -ex 'target remote :1234'", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    /// Where to wait for GDB on this computer; 0 chooses a free port
    #[arg(long, value_name = "PORT", default_value_t = 1234)]
    port: u16,
}

/// How often a wait looks whether the process should end.
const GLANCE: Duration = Duration::from_millis(50);

pub fn run(options: &Options) -> Result<ExitCode, String> {
    let mut server = Server::new(load::load(&options.load)?)?;
    let ended = terminal::interruption_or_end();
    let interrupted = Arc::default();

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
            eprintln!("lemu: GDB has killed the program, but the machine is kept with its past");
        }
        peers.free();
    }
}

/// Answers one GDB until it leaves.
fn connected(
    stream: TcpStream,
    server: &mut Server,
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

fn converse(
    mut stream: &TcpStream,
    arrivals: &Receiver<Arrival>,
    server: &mut Server,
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
