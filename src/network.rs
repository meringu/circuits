//! The network of the computer: one cable, and at its other end a router that is only here. What the computer sends over TCP
//! and UDP goes on as connections of this program, so it needs no rights. The addresses are those of QEMU's `user` network:
//! the computer gets 10.0.2.15 from DHCP, 10.0.2.2 is the computer that runs the simulator, and 10.0.2.3 answers for names.

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{ChecksumCapabilities, Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{
    ArpPacket, DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr,
    IpCidr, IpProtocol, Ipv4Packet, Ipv4Repr, TcpPacket, UdpPacket, UdpRepr,
};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

const COMPUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const NAMES: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
const ROUTER_CARD: EthernetAddress = EthernetAddress([0x52, 0x55, 10, 0, 2, 2]);

const LONGEST_FRAME: usize = 1514;
const HEADERS: usize = 14 + 20 + 8;
/// How much of a connection waits here in each direction
const ROOM: usize = 64 << 10;
/// The most connections at once, and as many ports for UDP
const MOST: usize = 256;

/// The port of the computer, and what it is talking to
type Between = (u16, SocketAddrV4);

pub struct Network {
    cable: Cable,
    interface: Interface,
    sockets: SocketSet<'static>,
    opening: HashMap<Between, Opening>,
    open: HashMap<Between, Open>,
    udp: HashMap<Between, Udp>,
    /// The address of the computer's card, which is known from its first frame
    card: EthernetAddress,
    /// The DNS server of the computer that runs this
    names: IpAddr,
}

struct Opening {
    result: Receiver<std::io::Result<TcpStream>>,
    /// The frame that asked for it, which is answered once it is open
    frame: Vec<u8>,
}

struct Open {
    stream: TcpStream,
    socket: SocketHandle,
    /// Whether the other side, and the computer, have said that nothing more comes
    ended: [bool; 2],
}

struct Udp {
    socket: UdpSocket,
    used: std::time::Instant,
}

impl Default for Network {
    fn default() -> Self {
        let mut cable = Cable::default();
        let mut interface = Interface::new(Config::new(ROUTER_CARD.into()), &mut cable, Instant::now());
        interface.update_ip_addrs(|a| a.push(IpCidr::new(ROUTER.into(), 24)).expect("there is room for one"));
        // It answers in the name of everybody that the computer connects to.
        interface.set_any_ip(true);
        let settings = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
        let mut servers = settings.lines().filter_map(|l| l.strip_prefix("nameserver")?.trim().parse().ok());
        Network {
            cable,
            interface,
            sockets: SocketSet::new(vec![]),
            opening: HashMap::new(),
            open: HashMap::new(),
            udp: HashMap::new(),
            card: EthernetAddress::BROADCAST,
            names: servers.next().unwrap_or(Ipv4Addr::LOCALHOST.into()),
        }
    }
}

impl Network {
    /// The next frame for the computer
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        self.cable.arriving.pop_front()
    }

    /// Takes a frame from the computer. One that makes no sense is lost, as on a real cable.
    pub fn send(&mut self, frame: &[u8]) {
        self.sort(frame);
    }

    fn sort(&mut self, bytes: &[u8]) -> Option<()> {
        let frame = EthernetFrame::new_checked(bytes).ok()?;
        self.card = frame.src_addr();
        if frame.ethertype() == EthernetProtocol::Arp {
            let asked = ArpPacket::new_checked(frame.payload()).ok()?;
            if [ROUTER, NAMES].iter().any(|a| asked.target_protocol_addr() == a.octets()) {
                self.pass(bytes);
            }
            return None;
        }
        if frame.ethertype() != EthernetProtocol::Ipv4 {
            return None;
        }
        let packet = Ipv4Packet::new_checked(frame.payload()).ok()?;
        let to = packet.dst_addr();
        match packet.next_header() {
            IpProtocol::Udp if !packet.more_frags() && packet.frag_offset() == 0 => {
                let udp = UdpPacket::new_checked(packet.payload()).ok()?;
                let to = SocketAddrV4::new(to, udp.dst_port());
                if to.port() == 67 { self.dhcp(udp.payload()) } else { self.udp(udp.src_port(), to, udp.payload()) }
            }
            IpProtocol::Tcp => {
                let tcp = TcpPacket::new_checked(packet.payload()).ok()?;
                let between = (tcp.src_port(), SocketAddrV4::new(to, tcp.dst_port()));
                if tcp.syn() && !tcp.ack() {
                    self.connect(between, bytes)
                } else {
                    self.pass(bytes)
                }
                Some(())
            }
            // Others can't be asked for an answer without more rights.
            IpProtocol::Icmp if [ROUTER, NAMES].contains(&to) => {
                self.pass(bytes);
                Some(())
            }
            _ => None,
        }
    }

    /// Gives a frame to the part that knows TCP, ARP and `ping`.
    fn pass(&mut self, frame: &[u8]) {
        self.cable.leaving.push_back(frame.to_vec());
        self.interface.poll(Instant::now(), &mut self.cable, &mut self.sockets);
    }

    /// The address that this program uses for one that the computer uses
    fn outside(&self, to: SocketAddrV4) -> SocketAddr {
        let address = match *to.ip() {
            ROUTER => Ipv4Addr::LOCALHOST.into(),
            NAMES => self.names,
            other => other.into(),
        };
        SocketAddr::new(address, to.port())
    }

    fn connect(&mut self, between: Between, frame: &[u8]) {
        if self.opening.contains_key(&between) {
            return;
        }
        if let Some(open) = self.open.get(&between) {
            let state = self.sockets.get::<tcp::Socket>(open.socket).state();
            if !matches!(state, tcp::State::TimeWait | tcp::State::Closed) {
                return self.pass(frame);
            }
            self.sockets.remove(open.socket);
            self.open.remove(&between);
        }
        // Without a socket for it, the answer is that nobody listens.
        if self.opening.len() + self.open.len() >= MOST {
            return self.pass(frame);
        }
        let (tell, result) = channel();
        let to = self.outside(between.1);
        std::thread::spawn(move || tell.send(TcpStream::connect_timeout(&to, Duration::from_secs(20))));
        self.opening.insert(between, Opening { result, frame: frame.to_vec() });
    }

    /// Moves what has come from outside, and what waits for it.
    pub fn poll(&mut self) {
        let ready: Vec<_> = self
            .opening
            .iter()
            .filter_map(|(&between, o)| match o.result.try_recv() {
                Err(TryRecvError::Empty) => None,
                result => Some((between, result.ok().and_then(Result::ok))),
            })
            .collect();
        for (between, stream) in ready {
            let frame = self.opening.remove(&between).expect("it was just there").frame;
            if let Some(stream) = stream.filter(|s| s.set_nonblocking(true).is_ok()) {
                stream.set_nodelay(true).ok();
                let room = || tcp::SocketBuffer::new(vec![0; ROOM]);
                let mut socket = tcp::Socket::new(room(), room());
                socket.set_nagle_enabled(false);
                socket.set_ack_delay(None);
                socket.listen((*between.1.ip(), between.1.port())).ok();
                let socket = self.sockets.add(socket);
                self.open.insert(between, Open { stream, socket, ended: [false; 2] });
            }
            self.pass(&frame);
        }
        if !self.open.is_empty() {
            self.interface.poll(Instant::now(), &mut self.cable, &mut self.sockets);
            self.open.retain(|_, open| {
                let on = open.carry(self.sockets.get_mut(open.socket));
                if !on {
                    self.sockets.remove(open.socket);
                }
                on
            });
            self.interface.poll(Instant::now(), &mut self.cable, &mut self.sockets);
        }
        self.receive_udp();
    }

    fn udp(&mut self, from: u16, to: SocketAddrV4, data: &[u8]) -> Option<()> {
        let between = (from, to);
        if !self.udp.contains_key(&between) {
            if self.udp.len() >= MOST {
                let oldest = *self.udp.iter().min_by_key(|(_, u)| u.used)?.0;
                self.udp.remove(&oldest);
            }
            let to = self.outside(to);
            let any: IpAddr =
                if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { std::net::Ipv6Addr::UNSPECIFIED.into() };
            let socket = UdpSocket::bind((any, 0)).ok()?;
            socket.set_nonblocking(true).ok()?;
            socket.connect(to).ok()?;
            self.udp.insert(between, Udp { socket, used: std::time::Instant::now() });
        }
        let udp = self.udp.get_mut(&between)?;
        udp.used = std::time::Instant::now();
        udp.socket.send(data).ok().map(|_| ())
    }

    fn receive_udp(&mut self) {
        const PATIENCE: Duration = Duration::from_secs(60);
        let mut data = [0; 1 << 16];
        for (&(port, from), udp) in &mut self.udp {
            while let Ok(len) = udp.socket.recv(&mut data) {
                udp.used = std::time::Instant::now();
                // Longer ones would have to be taken apart.
                if len <= LONGEST_FRAME - HEADERS {
                    let to = SocketAddrV4::new(COMPUTER, port);
                    self.cable.arriving.push_back(datagram(self.card, from, to, &data[..len]));
                }
            }
        }
        self.udp.retain(|_, u| u.used.elapsed() < PATIENCE);
    }

    /// Gives the computer its address, whichever it asks for.
    fn dhcp(&mut self, data: &[u8]) -> Option<()> {
        const DAY: u32 = 24 * 60 * 60;
        let packet = DhcpPacket::new_checked(data).ok()?;
        let asked = DhcpRepr::parse(&packet).ok()?;
        let other = |a: Option<Ipv4Addr>, right| a.is_some_and(|a| a != right);
        let message_type = match asked.message_type {
            DhcpMessageType::Discover => DhcpMessageType::Offer,
            DhcpMessageType::Request if other(asked.server_identifier, ROUTER) => return None,
            DhcpMessageType::Request if other(asked.requested_ip, COMPUTER) => DhcpMessageType::Nak,
            DhcpMessageType::Request => DhcpMessageType::Ack,
            _ => return None,
        };
        let mut names = asked.dns_servers.clone().unwrap_or_default();
        names.clear();
        names.push(NAMES).ok()?;
        let answer = DhcpRepr {
            message_type,
            your_ip: COMPUTER,
            server_ip: ROUTER,
            router: Some(ROUTER),
            subnet_mask: Some(MASK),
            requested_ip: None,
            client_identifier: None,
            server_identifier: Some(ROUTER),
            parameter_request_list: None,
            dns_servers: Some(names),
            max_size: None,
            lease_duration: Some(DAY),
            ..asked
        };
        let mut bytes = vec![0; answer.buffer_len()];
        answer.emit(&mut DhcpPacket::new_unchecked(&mut bytes)).ok()?;
        let to = SocketAddrV4::new(Ipv4Addr::BROADCAST, 68);
        self.cable.arriving.push_back(datagram(self.card, SocketAddrV4::new(ROUTER, 67), to, &bytes));
        Some(())
    }
}

impl Open {
    /// Moves bytes in both directions. False when the connection is over.
    fn carry(&mut self, socket: &mut tcp::Socket) -> bool {
        // If the computer has given up on it, the socket listens again.
        if socket.is_listening() || !socket.is_open() {
            return false;
        }
        let result = self.arrive(socket).and_then(|()| self.leave(socket));
        if result.is_err() {
            // The other side gets to know that with the next frame, so the socket is removed after that.
            socket.abort();
        }
        true
    }

    fn arrive(&mut self, socket: &mut tcp::Socket) -> std::io::Result<()> {
        while !self.ended[0] && socket.can_send() {
            let read = socket.send(|room| match self.stream.read(room) {
                Ok(n) => (n, Ok(n)),
                Err(e) => (0, Err(e)),
            });
            match read.map_err(std::io::Error::other)? {
                Ok(0) => {
                    self.ended[0] = true;
                    socket.close();
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn leave(&mut self, socket: &mut tcp::Socket) -> std::io::Result<()> {
        while socket.can_recv() {
            let written = socket.recv(|data| match self.stream.write(data) {
                Ok(n) => (n, Ok(n)),
                Err(e) => (0, Err(e)),
            });
            match written.map_err(std::io::Error::other)? {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let over = !socket.may_recv() && socket.state() != tcp::State::SynReceived;
        if over && !self.ended[1] {
            self.ended[1] = true;
            // It fails if the other side has closed the connection already.
            self.stream.shutdown(Shutdown::Write).ok();
        }
        Ok(())
    }
}

/// A frame with one UDP packet
fn datagram(card: EthernetAddress, from: SocketAddrV4, to: SocketAddrV4, data: &[u8]) -> Vec<u8> {
    let udp = UdpRepr { src_port: from.port(), dst_port: to.port() };
    let ip = Ipv4Repr {
        src_addr: *from.ip(),
        dst_addr: *to.ip(),
        next_header: IpProtocol::Udp,
        payload_len: udp.header_len() + data.len(),
        hop_limit: 64,
    };
    let ethernet = EthernetRepr { src_addr: ROUTER_CARD, dst_addr: card, ethertype: EthernetProtocol::Ipv4 };
    let mut bytes = vec![0; HEADERS + data.len()];
    let mut frame = EthernetFrame::new_unchecked(&mut bytes[..]);
    ethernet.emit(&mut frame);
    let mut packet = Ipv4Packet::new_unchecked(frame.payload_mut());
    let sums = ChecksumCapabilities::default();
    ip.emit(&mut packet, &sums);
    let (src, dst) = (ip.src_addr.into(), ip.dst_addr.into());
    let mut inner = UdpPacket::new_unchecked(packet.payload_mut());
    udp.emit(&mut inner, &src, &dst, data.len(), |room| room.copy_from_slice(data), &sums);
    bytes
}

/// The frames that are on their way
#[derive(Default)]
struct Cable {
    arriving: VecDeque<Vec<u8>>,
    leaving: VecDeque<Vec<u8>>,
}

struct Frame(Vec<u8>);
struct Place<'a>(&'a mut VecDeque<Vec<u8>>);

impl RxToken for Frame {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Place<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.push_back(frame);
        result
    }
}

impl Device for Cable {
    type RxToken<'a> = Frame;
    type TxToken<'a> = Place<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Frame, Place<'_>)> {
        Some((Frame(self.leaving.pop_front()?), Place(&mut self.arriving)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Place<'_>> {
        Some(Place(&mut self.arriving))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut about = DeviceCapabilities::default();
        about.medium = Medium::Ethernet;
        about.max_transmission_unit = LONGEST_FRAME;
        about
    }
}
