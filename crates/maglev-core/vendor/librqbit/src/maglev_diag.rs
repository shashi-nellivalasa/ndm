//! MAGLEV PATCH: counters that say why a torrent cannot reach its peers.
//!
//! librqbit's own connect counters (`stream_connect::ConnectStatsAtomic`) are per session and count a timed-out
//! connect as neither a success nor an error. These are per torrent and sort every failed outgoing connect into one
//! cause, so one log line can tell "every address is unreachable" from "peers want encryption" from "only uTP works".
//! Nothing here stores an address.

use std::{
    io,
    net::SocketAddr,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

pub use crate::torrent_state::half_open_limit;
use crate::{Error, stream_connect::ConnectionKind};

/// Why one outgoing peer connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// No answer before the connect timeout (dropped SYNs: NAT, firewall, dead host).
    ConnectTimeout,
    /// The host answered with a reset: reachable, but nothing listens on that port.
    Refused,
    /// No route to that network or host (for example IPv6 on a network without it).
    Unreachable,
    /// Any other connect error.
    ConnectOther,
    /// The socket connected but the peer's first bytes were not a BitTorrent handshake.
    /// An encrypted (MSE/PE) reply looks like this.
    HandshakeGarbage,
    /// The socket connected and the peer closed or reset it before its handshake arrived.
    /// A peer that requires encryption usually drops a plain handshake this way.
    HandshakeDisconnect,
    /// The socket connected but no handshake arrived in time.
    HandshakeTimeout,
    /// Wrong torrent, our own address, and other handshake refusals.
    HandshakeOther,
    /// The handshake worked; the connection ended later (normal churn, not a reachability problem).
    AfterHandshake,
}

fn io_outcome(e: &io::Error) -> Outcome {
    // Raw errno first: Android's libc numbers (Linux) are stable, `ErrorKind` mapping of some of them is newer than
    // the toolchains this crate supports.
    match e.raw_os_error() {
        Some(111) => return Outcome::Refused,                 // ECONNREFUSED
        Some(101) | Some(113) => return Outcome::Unreachable, // ENETUNREACH, EHOSTUNREACH
        Some(110) => return Outcome::ConnectTimeout,          // ETIMEDOUT
        _ => {}
    }
    match e.kind() {
        io::ErrorKind::ConnectionRefused => Outcome::Refused,
        io::ErrorKind::TimedOut => Outcome::ConnectTimeout,
        _ => Outcome::ConnectOther,
    }
}

fn tcp_outcome(e: &librqbit_dualstack_sockets::Error) -> Outcome {
    match e {
        librqbit_dualstack_sockets::Error::Connect(io) => io_outcome(io),
        _ => Outcome::ConnectOther,
    }
}

fn utp_outcome(e: &librqbit_utp::Error) -> Outcome {
    match e {
        librqbit_utp::Error::ErrorSendingSyn(io) => io_outcome(io),
        _ => Outcome::ConnectOther,
    }
}

/// Sorts the error that ended an outgoing connection. `handshake_done` is true once the peer's handshake was accepted.
pub fn classify(err: &Error, handshake_done: bool) -> Outcome {
    if handshake_done {
        return Outcome::AfterHandshake;
    }
    match err {
        Error::Timeout("connecting") => Outcome::ConnectTimeout,
        Error::Timeout(_) => Outcome::HandshakeTimeout,
        Error::TcpConnect(e) => tcp_outcome(e),
        Error::UtpConnect(e) => utp_outcome(e),
        // Both raced and failed. TCP says more (a reset or a missing route); uTP over UDP mostly cannot tell.
        Error::Connect { tcp, utp } => match tcp_outcome(tcp) {
            Outcome::ConnectOther => utp_outcome(utp),
            o => o,
        },
        Error::SocksConnect(_) | Error::ConnectDisabled | Error::UtpDisabled | Error::TcpDisabled => {
            Outcome::ConnectOther
        }
        Error::DeserializeHandshake(_) => Outcome::HandshakeGarbage,
        Error::PeerDisconnectedReadingHandshake | Error::ReadHandshake(_) | Error::WriteHandshake(_) => {
            Outcome::HandshakeDisconnect
        }
        _ => Outcome::HandshakeOther,
    }
}

#[derive(Default)]
struct FamilyAtomic {
    attempts: AtomicU64,
    connected_tcp: AtomicU64,
    connected_utp: AtomicU64,
    connected_other: AtomicU64,
    handshakes: AtomicU64,
    outcomes: [AtomicU64; 9],
}

fn outcome_index(o: Outcome) -> usize {
    match o {
        Outcome::ConnectTimeout => 0,
        Outcome::Refused => 1,
        Outcome::Unreachable => 2,
        Outcome::ConnectOther => 3,
        Outcome::HandshakeGarbage => 4,
        Outcome::HandshakeDisconnect => 5,
        Outcome::HandshakeTimeout => 6,
        Outcome::HandshakeOther => 7,
        Outcome::AfterHandshake => 8,
    }
}

/// Totals since the torrent went live, for one address family.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FamilyDiag {
    pub attempts: u64,
    pub connected_tcp: u64,
    pub connected_utp: u64,
    pub connected_other: u64,
    pub handshakes: u64,
    pub timeouts: u64,
    pub refused: u64,
    pub unreachable: u64,
    pub connect_other: u64,
    pub handshake_garbage: u64,
    pub handshake_disconnect: u64,
    pub handshake_timeout: u64,
    pub handshake_other: u64,
    pub after_handshake: u64,
}

impl FamilyAtomic {
    fn snapshot(&self) -> FamilyDiag {
        let o = |i: usize| self.outcomes[i].load(Relaxed);
        FamilyDiag {
            attempts: self.attempts.load(Relaxed),
            connected_tcp: self.connected_tcp.load(Relaxed),
            connected_utp: self.connected_utp.load(Relaxed),
            connected_other: self.connected_other.load(Relaxed),
            handshakes: self.handshakes.load(Relaxed),
            timeouts: o(0),
            refused: o(1),
            unreachable: o(2),
            connect_other: o(3),
            handshake_garbage: o(4),
            handshake_disconnect: o(5),
            handshake_timeout: o(6),
            handshake_other: o(7),
            after_handshake: o(8),
        }
    }
}

/// Per-torrent outgoing connect counters, split by address family.
#[derive(Default)]
pub(crate) struct ConnectDiagAtomic {
    v4: FamilyAtomic,
    v6: FamilyAtomic,
}

impl ConnectDiagAtomic {
    fn fam(&self, addr: SocketAddr) -> &FamilyAtomic {
        // A v4-mapped v6 address is a v4 peer.
        let v6 = match addr {
            SocketAddr::V4(_) => false,
            SocketAddr::V6(a) => a.ip().to_ipv4_mapped().is_none(),
        };
        if v6 { &self.v6 } else { &self.v4 }
    }

    pub(crate) fn attempt(&self, addr: SocketAddr) {
        self.fam(addr).attempts.fetch_add(1, Relaxed);
    }

    pub(crate) fn connected(&self, addr: SocketAddr, kind: ConnectionKind) {
        let f = self.fam(addr);
        match kind {
            ConnectionKind::Tcp => &f.connected_tcp,
            ConnectionKind::Utp => &f.connected_utp,
            ConnectionKind::Socks => &f.connected_other,
        }
        .fetch_add(1, Relaxed);
    }

    pub(crate) fn handshake(&self, addr: SocketAddr) {
        self.fam(addr).handshakes.fetch_add(1, Relaxed);
    }

    pub(crate) fn ended(&self, addr: SocketAddr, outcome: Outcome) {
        self.fam(addr).outcomes[outcome_index(outcome)].fetch_add(1, Relaxed);
    }

    pub(crate) fn snapshot(&self) -> (FamilyDiag, FamilyDiag) {
        (self.v4.snapshot(), self.v6.snapshot())
    }
}

/// One torrent's reachability picture: outgoing connects by family plus where its known peers stand now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConnectDiag {
    pub v4: FamilyDiag,
    pub v6: FamilyDiag,
    /// Every address ever known for this torrent.
    pub seen: u64,
    pub live: u64,
    pub connecting: u64,
    pub queued: u64,
    pub dead: u64,
    /// Queued addresses that have never had a connect attempt or an incoming connection.
    pub never_tried: u64,
    /// Known addresses that are IPv6.
    pub seen_v6: u64,
}

/// Session-wide incoming connections: peers that reached us, and how their handshake went.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IncomingDiag {
    pub tcp: u64,
    pub utp: u64,
    pub ok: u64,
    /// The first bytes were not a BitTorrent handshake: almost always an encrypted (MSE/PE) peer.
    pub garbage: u64,
    pub other_errors: u64,
}

#[derive(Default)]
pub(crate) struct IncomingDiagAtomic {
    tcp: AtomicU64,
    utp: AtomicU64,
    ok: AtomicU64,
    garbage: AtomicU64,
    other_errors: AtomicU64,
}

impl IncomingDiagAtomic {
    pub(crate) fn accepted(&self, kind: ConnectionKind) {
        match kind {
            ConnectionKind::Utp => &self.utp,
            _ => &self.tcp,
        }
        .fetch_add(1, Relaxed);
    }

    pub(crate) fn handshake_result(&self, res: &Result<(), &Error>) {
        match res {
            Ok(()) => &self.ok,
            Err(Error::DeserializeHandshake(_)) => &self.garbage,
            Err(_) => &self.other_errors,
        }
        .fetch_add(1, Relaxed);
    }

    pub(crate) fn snapshot(&self) -> IncomingDiag {
        IncomingDiag {
            tcp: self.tcp.load(Relaxed),
            utp: self.utp.load(Relaxed),
            ok: self.ok.load(Relaxed),
            garbage: self.garbage.load(Relaxed),
            other_errors: self.other_errors.load(Relaxed),
        }
    }
}

