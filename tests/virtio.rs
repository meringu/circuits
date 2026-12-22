//! The disk, the network card and what is at the other end of its cable, used as a program does: through the registers and
//! queues in memory.

use circuits::machine::{RAM, RAM_SIZE};
use circuits::network::Network;
use circuits::virtio::Device;
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, IpAddress, IpCidr, Ipv4Address};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::time::Duration;

const SIZE: u64 = 8;
const NEXT: u16 = 1;
const FOR_DEVICE: u16 = 2;

/// A program that uses one device
struct Driver {
    device: Device,
    ram: Vec<u8>,
    asked: [u16; 2],
}

impl Driver {
    fn new(device: Device, kind: u32, queues: u64) -> Driver {
        let mut d = Driver { device, ram: vec![0; RAM_SIZE as usize], asked: [0; 2] };
        assert_eq!([0, 4, 8].map(|at| d.get(at)), [0x7472_6976, 2, kind]);
        d.set(0x70, 0);
        d.set(0x70, 3);
        d.set(0x24, 1);
        d.set(0x20, 1);
        d.set(0x70, 11);
        assert_eq!(d.get(0x70), 11, "it agrees");
        for q in 0..queues {
            d.set(0x30, q as u32);
            assert!(d.get(0x34) >= SIZE as u32);
            d.set(0x38, SIZE as u32);
            for (at, part) in [0x80, 0x90, 0xa0].into_iter().zip(0..) {
                d.set(at, Driver::place(q, part) as u32);
                d.set(at + 4, 0);
            }
            d.set(0x44, 1);
        }
        d.set(0x70, 15);
        d
    }

    /// Where the parts, the requests and the answers of a queue are
    fn place(queue: u64, part: u64) -> u64 {
        RAM + queue * 0x3000 + part * 0x1000
    }

    fn get(&self, at: u64) -> u32 {
        (self.device.read(at & !7) >> ((at & 4) * 8)) as u32
    }

    fn set(&mut self, at: u64, value: u32) {
        let shift = at & 4;
        self.device.write(at & !7, (value as u64) << (shift * 8), 15 << shift, &mut self.ram);
    }

    fn bytes(&mut self, at: u64, len: usize) -> &mut [u8] {
        &mut self.ram[(at - RAM) as usize..][..len]
    }

    fn put(&mut self, queue: u64, i: u64, address: u64, len: usize, flags: u16) {
        let part = [&address.to_le_bytes()[..], &(len as u32).to_le_bytes(), &flags.to_le_bytes(), &[i as u8 + 1, 0]];
        self.bytes(Driver::place(queue, 0) + i * 16, 16).copy_from_slice(&part.concat());
    }

    fn ask(&mut self, queue: u64, first: u16) {
        let asked = self.asked[queue as usize];
        let requests = Driver::place(queue, 1);
        self.bytes(requests + 4 + asked as u64 % SIZE * 2, 2).copy_from_slice(&first.to_le_bytes());
        self.asked[queue as usize] = asked.wrapping_add(1);
        self.bytes(requests + 2, 2).copy_from_slice(&asked.wrapping_add(1).to_le_bytes());
        self.set(0x50, queue as u32);
    }

    /// How many requests are done
    fn done(&mut self, queue: u64) -> u16 {
        u16::from_le_bytes(self.bytes(Driver::place(queue, 2) + 2, 2).try_into().unwrap())
    }

    /// Gives a disk an order, and gives what it says about it.
    fn disk(&mut self, kind: u32, sector: u64, data: u64, len: usize) -> u8 {
        let order = RAM + 0x10000;
        self.bytes(order, 4).copy_from_slice(&kind.to_le_bytes());
        self.bytes(order + 8, 8).copy_from_slice(&sector.to_le_bytes());
        self.bytes(order + 16, 1)[0] = 99;
        self.put(0, 0, order, 16, NEXT);
        self.put(0, 1, data, len, if kind == 0 { NEXT | FOR_DEVICE } else { NEXT });
        self.put(0, 2, order + 16, 1, FOR_DEVICE);
        self.ask(0, 0);
        assert_eq!(self.done(0), self.asked[0]);
        self.bytes(order + 16, 1)[0]
    }
}

#[test]
fn a_disk_keeps_what_is_written() {
    let path = std::env::temp_dir().join(format!("circuits-disk-{}", std::process::id()));
    std::fs::write(&path, vec![7; 100 * 512]).unwrap();
    let mut d = Driver::new(Device::disk(&path).unwrap(), 2, 1);
    assert!(Device::disk(&path).is_err(), "it is in use");
    assert_eq!((d.get(0x100), d.get(0x104)), (100, 0));
    let (from, to) = (RAM + 0x20000, RAM + 0x30000);
    // More often than the queue is long
    for n in 0..20 {
        d.bytes(from, 1024).fill(n);
        assert_eq!(d.disk(1, n as u64 * 2, from, 1024), 0);
        assert_eq!(d.disk(0, n as u64 * 2, to, 1024), 0);
        assert!(d.bytes(to, 1024).iter().all(|&b| b == n));
    }
    assert_eq!(d.disk(4, 0, from, 0), 0);
    assert_eq!(d.disk(0, 99, to, 1024), 1, "beyond the end");
    assert_eq!(d.disk(1, 100, from, 512), 1, "beyond the end");
    assert_eq!(d.disk(1, u64::MAX, from, 512), 1, "beyond the end");
    assert_eq!(d.disk(0, 0, to, 100), 1, "a part of a sector");
    assert_eq!(d.disk(77, 0, from, 0), 2, "an order that no disk knows");
    let all = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let right = (0..100).flat_map(|sector| [if sector < 40 { sector / 2 } else { 7 }; 512]);
    assert!(all.into_iter().eq(right));
}

#[test]
fn a_queue_that_makes_no_sense_stops_the_device() {
    const BROKEN: u32 = 64;
    let mut d = Driver::new(Device::random().unwrap(), 4, 1);
    d.put(0, 0, RAM + 0x20000, 64, FOR_DEVICE);
    d.ask(0, 0);
    assert_eq!((d.done(0), d.get(0x70)), (1, 15));
    assert!(d.bytes(RAM + 0x20000, 64).iter().any(|&b| b != 0));

    type Break = fn(&mut Driver);
    let ways: [Break; 4] = [
        |d| d.put(0, 0, 0x1000, 64, FOR_DEVICE),
        |d| d.put(0, 0, RAM + RAM_SIZE - 8, 64, FOR_DEVICE),
        |d| d.put(0, 0, u64::MAX, 64, FOR_DEVICE),
        // Each part is followed by the next, and the last by one that isn't there.
        |d| (0..SIZE).for_each(|i| d.put(0, i, RAM + 0x20000, 8, NEXT | FOR_DEVICE)),
    ];
    for way in ways {
        let mut d = Driver::new(Device::random().unwrap(), 4, 1);
        way(&mut d);
        d.ask(0, 0);
        assert_eq!((d.done(0), d.get(0x70)), (0, 15 | BROKEN));
    }
}

/// A network card, as smoltcp uses one. Part `i` of the first queue has room for one frame.
struct Card(Driver, u16);

const FRAMES: u64 = RAM + 0x20000;
const LEAVING: u64 = RAM + 0x40000;
const ROOM: usize = 2048;

impl Card {
    fn new() -> Card {
        let mut d = Driver::new(Device::card(Network::default()), 1, 2);
        for i in 0..SIZE {
            d.put(0, i, FRAMES + i * ROOM as u64, ROOM, FOR_DEVICE);
            d.ask(0, i as u16);
        }
        Card(d, 0)
    }
}

struct Frame(Vec<u8>);
struct Leaving<'a>(&'a mut Driver);

impl RxToken for Frame {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Leaving<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let result = f(self.0.bytes(LEAVING + 12, len));
        self.0.put(1, 0, LEAVING, 12 + len, 0);
        self.0.ask(1, 0);
        result
    }
}

impl smoltcp::phy::Device for Card {
    type RxToken<'a> = Frame;
    type TxToken<'a> = Leaving<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Frame, Leaving<'_>)> {
        let Card(d, seen) = self;
        d.device.poll(&mut d.ram);
        if d.done(0) == *seen {
            return None;
        }
        let answer = Driver::place(0, 2) + 4 + *seen as u64 % SIZE * 8;
        let [first, len] = [0, 4].map(|at| u32::from_le_bytes(d.bytes(answer + at, 4).try_into().unwrap()));
        let frame = d.bytes(FRAMES + first as u64 * ROOM as u64, len as usize)[12..].to_vec();
        *seen = seen.wrapping_add(1);
        d.ask(0, first as u16);
        Some((Frame(frame), Leaving(d)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Leaving<'_>> {
        Some(Leaving(&mut self.0))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut about = DeviceCapabilities::default();
        about.medium = Medium::Ethernet;
        about.max_transmission_unit = 1514;
        about
    }
}

/// A computer on the cable
struct Computer {
    card: Card,
    interface: Interface,
    sockets: SocketSet<'static>,
}

impl Computer {
    /// It has its address from DHCP.
    fn new() -> Computer {
        let mut card = Card::new();
        let address = EthernetAddress([0x52, 0x54, 0, 0x12, 0x34, 0x56]);
        let interface = Interface::new(Config::new(address.into()), &mut card, Instant::now());
        let mut c = Computer { card, interface, sockets: SocketSet::new(vec![]) };
        let dhcp = c.sockets.add(dhcpv4::Socket::new());
        let (address, router, names) = c.wait(|c| match c.sockets.get_mut::<dhcpv4::Socket>(dhcp).poll() {
            Some(dhcpv4::Event::Configured(all)) => Some((all.address, all.router, all.dns_servers.to_vec())),
            _ => None,
        });
        let ip = |last| Ipv4Address::new(10, 0, 2, last);
        assert_eq!((address.to_string().as_str(), router, names), ("10.0.2.15/24", Some(ip(2)), vec![ip(3)]));
        c.interface.update_ip_addrs(|all| all.push(IpCidr::Ipv4(address)).unwrap());
        c.interface.routes_mut().add_default_ipv4_route(ip(2)).unwrap();
        c
    }

    fn wait<T>(&mut self, mut look: impl FnMut(&mut Computer) -> Option<T>) -> T {
        let start = std::time::Instant::now();
        loop {
            self.interface.poll(Instant::now(), &mut self.card, &mut self.sockets);
            if let Some(found) = look(self) {
                return found;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "nothing came");
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    fn connect(&mut self, port: u16, own: u16) -> smoltcp::iface::SocketHandle {
        let room = || tcp::SocketBuffer::new(vec![0; 30_000]);
        let mut socket = tcp::Socket::new(room(), room());
        socket.connect(self.interface.context(), (IpAddress::v4(10, 0, 2, 2), port), own).unwrap();
        self.sockets.add(socket)
    }
}

#[test]
fn connections_go_out() {
    const LEN: usize = 1_000_000;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // Answers with everything that it got, once the other side has said that nothing more comes
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let mut stream = listener.accept().unwrap().0;
            let mut all = vec![];
            stream.read_to_end(&mut all).unwrap();
            stream.write_all(&all).unwrap();
        }
    });
    let mut c = Computer::new();
    let data: Vec<u8> = (0..LEN).map(|i| ((i * i) >> 7) as u8).collect();
    // The second one has the same port as the first.
    for _ in 0..2 {
        let handle = c.connect(port, 50_000);
        let (mut sent, mut got) = (0, vec![]);
        c.wait(|c| {
            let socket = c.sockets.get_mut::<tcp::Socket>(handle);
            if sent < LEN && socket.can_send() {
                sent += socket.send_slice(&data[sent..]).unwrap();
                if sent == LEN {
                    socket.close();
                }
            }
            while socket.can_recv() {
                socket.recv(|d| (d.len(), got.extend_from_slice(d))).unwrap();
            }
            (sent == LEN && !socket.may_recv()).then_some(())
        });
        assert!(got == data, "{} of {LEN} bytes came back", got.len());
        c.sockets.remove(handle);
    }
    server.join().unwrap();
}

#[test]
fn a_port_without_a_program_refuses() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let mut c = Computer::new();
    let handle = c.connect(port, 50_000);
    c.wait(|c| (c.sockets.get::<tcp::Socket>(handle).state() == tcp::State::Closed).then_some(()));
}

#[test]
fn datagrams_go_out_and_answers_come_back() {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = server.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut data = [0; 100];
        let (len, from) = server.recv_from(&mut data).unwrap();
        data[..len].reverse();
        server.send_to(&data[..len], from).unwrap();
    });
    let mut c = Computer::new();
    let room = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 1000]);
    let mut socket = udp::Socket::new(room(), room());
    socket.bind(50_000).unwrap();
    let to = (IpAddress::v4(10, 0, 2, 2), port);
    socket.send_slice(b"kia ora", to).unwrap();
    let handle = c.sockets.add(socket);
    let (data, from) = c.wait(|c| {
        let (data, about) = c.sockets.get_mut::<udp::Socket>(handle).recv().ok()?;
        Some((data.to_vec(), about.endpoint))
    });
    assert_eq!((&data[..], from), (&b"aro aik"[..], to.into()));
    server.join().unwrap();
}
