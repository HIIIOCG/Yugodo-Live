//! VMC over UDP. Behind the `udp` feature (off by default) and never started
//! by anything in this crate: the caller decides when to open the port, after
//! telling the user.
//!
//! The default is the loopback interface (`127.0.0.1`), which only accepts
//! senders on this computer. [`VmcUdpReceiver::bind`] with
//! [`Listen::LocalNetwork`] binds `0.0.0.0` instead, so a VSeeFace / Warudo /
//! phone on another device can send to this PC's LAN address. That opens the
//! port to the network and Windows shows its firewall prompt the first time;
//! it must only happen after the user switched it on and pressed Connect.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Instant;

use crate::vmc::VmcReceiver;
use crate::MotionFrame;

/// Largest datagram read; VMC advises bundles of at most 1500 bytes.
const BUFFER_SIZE: usize = 65_536;

/// Which interfaces to listen on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Listen {
    /// `127.0.0.1`: senders on this computer only.
    #[default]
    Loopback,
    /// `0.0.0.0`: any device on the local network (firewall prompt).
    LocalNetwork,
}

impl Listen {
    pub fn address(self) -> Ipv4Addr {
        match self {
            Listen::Loopback => Ipv4Addr::LOCALHOST,
            Listen::LocalNetwork => Ipv4Addr::UNSPECIFIED,
        }
    }
}

/// A non-blocking VMC listener.
pub struct VmcUdpReceiver {
    socket: UdpSocket,
    listen: Listen,
    buffer: Vec<u8>,
    pub receiver: VmcReceiver,
    /// Datagrams accepted (decoded or not) since binding.
    pub packets: u64,
    /// Who sent the last accepted datagram.
    pub last_sender: Option<SocketAddr>,
    /// When the last accepted datagram arrived.
    pub last_packet: Option<Instant>,
}

impl VmcUdpReceiver {
    /// Bind `127.0.0.1:port` (VMC convention: [`crate::vmc::DEFAULT_PORT`]).
    pub fn bind_localhost(port: u16) -> io::Result<Self> {
        Self::bind(Listen::Loopback, port)
    }

    /// Bind `port` on the loopback interface or on every interface.
    pub fn bind(listen: Listen, port: u16) -> io::Result<Self> {
        let socket = UdpSocket::bind((listen.address(), port))?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            listen,
            buffer: vec![0; BUFFER_SIZE],
            receiver: VmcReceiver::new(),
            packets: 0,
            last_sender: None,
            last_packet: None,
        })
    }

    pub fn listen(&self) -> Listen {
        self.listen
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Read every datagram waiting right now. In loopback mode datagrams
    /// that are not from a loopback address are skipped; datagrams that do
    /// not decode are counted but add nothing. Returns how many messages
    /// were understood.
    pub fn poll(&mut self) -> io::Result<usize> {
        let mut understood = 0;
        loop {
            match self.socket.recv_from(&mut self.buffer) {
                Ok((size, from)) => {
                    if self.listen == Listen::Loopback && !from.ip().is_loopback() {
                        continue;
                    }
                    self.packets += 1;
                    self.last_sender = Some(from);
                    self.last_packet = Some(Instant::now());
                    if let Ok(count) = self.receiver.feed_packet(&self.buffer[..size]) {
                        understood += count;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(understood),
                // Windows reports ICMP "port unreachable" from earlier sends here.
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(error) => return Err(error),
            }
        }
    }

    /// The current state as standard data.
    pub fn frame(&self, timestamp: f64) -> MotionFrame {
        self.receiver.frame(timestamp)
    }
}
