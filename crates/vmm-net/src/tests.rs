//! Le NAT face à un vrai client TCP/IP (smoltcp) dans le rôle de l'invité, et à
//! des serveurs locaux dans celui d'Internet.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr};
use vmm_devices::{MAX_FRAME_LEN, NetBackend};

use crate::{NetworkSettings, Subnet, Switch, SwitchPort, UserNetwork};

const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const DNS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);

const TIMEOUT: Duration = Duration::from_secs(20);

struct Cable(Box<dyn NetBackend>);

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut dyn NetBackend);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.send(frame);
        result
    }
}

impl phy::Device for Cable {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(Rx, Tx<'_>)> {
        let frame = self.0.receive()?;
        Some((Rx(frame), Tx(self.0.as_mut())))
    }

    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Tx<'_>> {
        Some(Tx(self.0.as_mut()))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = MAX_FRAME_LEN;
        capabilities
    }
}

struct Client {
    cable: Cable,
    interface: Interface,
    sockets: SocketSet<'static>,
    wake: Receiver<()>,
    address: Ipv4Addr,
    router: Option<Ipv4Addr>,
}

impl Client {
    /// Client configuré par DHCP. La passerelle y mène aux serveurs du test.
    fn new() -> Self {
        let loopback = Some(Ipv4Addr::LOCALHOST.into());
        let settings = NetworkSettings::private(Vec::new());
        let network = UserNetwork::with_gateway_target(&settings, loopback).unwrap();
        let client = Self::on(Box::new(network), 1);
        assert_eq!((client.address, client.router), (GUEST, Some(GATEWAY)));
        client
    }

    /// Client dont l'adresse MAC finit par `card`, configuré par DHCP.
    fn on(mut network: Box<dyn NetBackend>, card: u8) -> Self {
        let (tx, wake) = channel();
        let notify = move || {
            let _ = tx.send(());
        };
        network.start(Box::new(notify)).unwrap();
        let mut cable = Cable(network);
        let mac = HardwareAddress::Ethernet(EthernetAddress([2, 0, 0, 0, 0, card]));
        let now = smoltcp::time::Instant::now();
        let interface = Interface::new(Config::new(mac), &mut cable, now);
        let mut client = Self {
            cable,
            interface,
            sockets: SocketSet::new(vec![]),
            wake,
            address: Ipv4Addr::UNSPECIFIED,
            router: None,
        };

        let handle = client.sockets.add(dhcpv4::Socket::new());
        let lease = client.wait(
            |sockets| match sockets.get_mut::<dhcpv4::Socket>(handle).poll() {
                Some(dhcpv4::Event::Configured(config)) => Some((
                    config.address,
                    config.router,
                    config.dns_servers.iter().copied().collect::<Vec<_>>(),
                )),
                _ => None,
            },
        );
        assert_eq!(lease.0.prefix_len(), 24);
        let dns = lease.1.map(|_| DNS);
        assert_eq!(lease.2, dns.as_slice());
        client.address = lease.0.address();
        client.router = lease.1;
        client.interface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(lease.0)).unwrap();
        });
        if let Some(router) = client.router {
            let routes = client.interface.routes_mut();
            routes.add_default_ipv4_route(router).unwrap();
        }
        client
    }

    /// Fait tourner le client jusqu'à ce que `step` donne un résultat.
    fn wait<T>(&mut self, mut step: impl FnMut(&mut SocketSet<'static>) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let now = smoltcp::time::Instant::now();
            self.interface.poll(now, &mut self.cable, &mut self.sockets);
            if let Some(result) = step(&mut self.sockets) {
                return result;
            }
            assert!(Instant::now() < deadline, "le NAT ne répond pas");
            let _ = self.wake.recv_timeout(Duration::from_millis(2));
        }
    }

    fn connect(&mut self, ip: Ipv4Addr, port: u16, local_port: u16) -> SocketHandle {
        let buffer = || tcp::SocketBuffer::new(vec![0; 1 << 16]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        socket
            .connect(self.interface.context(), (ip, port), local_port)
            .unwrap();
        self.sockets.add(socket)
    }
}

#[test]
fn tcp_carries_bulk_data_and_half_close() {
    const LEN: usize = 8 << 20;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    // Lit tout jusqu'à la fin annoncée par le client, puis seulement répond.
    let server = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut data = Vec::new();
        stream.read_to_end(&mut data).unwrap();
        stream.write_all(&data).unwrap();
        data.len()
    });

    let mut client = Client::new();
    let handle = client.connect(GATEWAY, port, 40_000);
    let byte = |i: usize| (i % 251) as u8;
    let (mut sent, mut received) = (0, 0);
    let mut buffer = vec![0; 1 << 16];
    client.wait(|sockets| {
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        while socket.can_send() && sent < LEN {
            let chunk: Vec<u8> = (sent..LEN.min(sent + (1 << 16))).map(byte).collect();
            sent += socket.send_slice(&chunk).unwrap();
            if sent == LEN {
                socket.close();
            }
        }
        while socket.can_recv() {
            let len = socket.recv_slice(&mut buffer).unwrap();
            for (i, &value) in buffer[..len].iter().enumerate() {
                assert_eq!(value, byte(received + i));
            }
            received += len;
        }
        (sent == LEN && !socket.may_recv()).then_some(())
    });
    assert_eq!(received, LEN);
    assert_eq!(server.join().unwrap(), LEN);
}

#[test]
fn the_gateway_serves_the_guest() {
    let mut network = UserNetwork::new(&NetworkSettings::private(Vec::new())).unwrap();
    let service = |mut stream: TcpStream| {
        let mut data = [0; 5];
        stream.read_exact(&mut data).unwrap();
        stream.write_all(&data).unwrap();
    };
    network.serve(445, Arc::new(service));
    let mut client = Client::on(Box::new(network), 1);
    let handle = client.connect(GATEWAY, 445, 40_100);
    let elsewhere = client.connect(DNS, 445, 40_101);
    let mut sent = false;
    let reply = client.wait(|sockets| {
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        if socket.can_send() && !sent {
            sent = true;
            socket.send_slice(b"salut").unwrap();
        }
        (socket.recv_queue() == 5).then(|| socket.recv(|data| (5, data.to_vec())).unwrap())
    });
    assert_eq!(reply, b"salut");
    client.wait(|sockets| {
        let socket = sockets.get_mut::<tcp::Socket>(elsewhere);
        (socket.state() == tcp::State::Closed).then_some(())
    });
}

#[test]
fn connections_to_one_server_stay_apart() {
    const COUNT: u16 = 40;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            thread::spawn(move || {
                let mut data = [0; 2];
                stream.read_exact(&mut data).unwrap();
                stream.write_all(&data).unwrap();
            });
        }
    });
    let mut client = Client::new();
    let handles: Vec<_> = (0..COUNT)
        .map(|i| client.connect(GATEWAY, port, 41_000 + i))
        .collect();
    let mut sent = [false; COUNT as usize];
    let mut done = [false; COUNT as usize];
    client.wait(|sockets| {
        for (i, &handle) in handles.iter().enumerate() {
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            if socket.can_send() && !sent[i] {
                socket.send_slice(&(i as u16).to_be_bytes()).unwrap();
                sent[i] = true;
            }
            if socket.recv_queue() >= 2 {
                let mut reply = [0; 2];
                socket.recv_slice(&mut reply).unwrap();
                assert_eq!(u16::from_be_bytes(reply), i as u16);
                done[i] = true;
            }
        }
        done.iter().all(|&d| d).then_some(())
    });
}

#[test]
fn refused_connections_are_reported() {
    // Port libéré aussitôt : plus personne n'y écoute.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut client = Client::new();
    // Refus par le serveur, puis par les règles du NAT.
    for (i, (ip, port)) in [(GATEWAY, port), (Ipv4Addr::new(169, 254, 1, 1), 80)]
        .into_iter()
        .enumerate()
    {
        let handle = client.connect(ip, port, 42_000 + i as u16);
        client.wait(|sockets| {
            let state = sockets.get::<tcp::Socket>(handle).state();
            assert_ne!(state, tcp::State::Established);
            (state == tcp::State::Closed).then_some(())
        });
    }
}

#[test]
fn udp_replies_come_back() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut buffer = [0; 2048];
        while let Ok((len, from)) = server.recv_from(&mut buffer) {
            buffer[..len].reverse();
            server.send_to(&buffer[..len], from).unwrap();
        }
    });
    let mut client = Client::new();
    let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]);
    let mut socket = udp::Socket::new(buffer(), buffer());
    socket.bind(5000).unwrap();
    // La plus grande charge qui tient dans une trame.
    let message: Vec<u8> = (0..1472u32).map(|i| i as u8).collect();
    socket.send_slice(&message, (GATEWAY, port)).unwrap();
    let handle = client.sockets.add(socket);
    let (reply, from) = client.wait(|sockets| {
        let socket = sockets.get_mut::<udp::Socket>(handle);
        let (data, meta) = socket.recv().ok()?;
        Some((data.to_vec(), meta.endpoint))
    });
    assert!(reply.iter().eq(message.iter().rev()));
    assert_eq!((from.addr, from.port), (GATEWAY.into(), port));
}

/// Client qui renvoie, en TCP et en UDP, ce qu'il reçoit sur le port 7.
fn echo(mut client: Client, stop: Arc<AtomicBool>) {
    let listen = |sockets: &mut SocketSet<'static>| {
        let buffer = || tcp::SocketBuffer::new(vec![0; 1 << 16]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        socket.listen(7).unwrap();
        sockets.add(socket)
    };
    let mut listener = listen(&mut client.sockets);
    let mut open = Vec::new();
    let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]);
    let mut socket = udp::Socket::new(buffer(), buffer());
    socket.bind(7).unwrap();
    let datagrams = client.sockets.add(socket);
    let mut data = vec![0; 1 << 14];
    while !stop.load(Ordering::Relaxed) {
        let now = smoltcp::time::Instant::now();
        let Client {
            interface,
            cable,
            sockets,
            ..
        } = &mut client;
        interface.poll(now, cable, sockets);
        if sockets.get::<tcp::Socket>(listener).is_active() {
            open.push(std::mem::replace(&mut listener, listen(sockets)));
        }
        for &handle in &open {
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            let room = socket.send_capacity() - socket.send_queue();
            if socket.can_recv() && room >= data.len() {
                let len = socket.recv_slice(&mut data).unwrap();
                socket.send_slice(&data[..len]).unwrap();
            } else if socket.state() == tcp::State::CloseWait && !socket.can_recv() {
                socket.close();
            }
        }
        let socket = sockets.get_mut::<udp::Socket>(datagrams);
        if let Ok((len, meta)) = socket.recv_slice(&mut data) {
            socket.send_slice(&data[..len], meta).unwrap();
        }
        let _ = client.wake.recv_timeout(Duration::from_millis(2));
    }
}

fn plug(switch: &Switch) -> Box<SwitchPort> {
    Box::new(SwitchPort::connect(switch.address(), switch.key()).unwrap())
}

fn network(internet: bool, forwards: &[String]) -> NetworkSettings {
    NetworkSettings {
        subnet: Subnet::PRIVATE,
        internet,
        dhcp: Some(Subnet::PRIVATE.default_range()),
        forwards: forwards.iter().map(|text| text.parse().unwrap()).collect(),
        leases: Vec::new(),
    }
}

#[test]
fn switched_guests_are_reachable_from_each_other_and_the_host() {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let tcp_port = tcp.local_addr().unwrap().port();
    let udp_port = udp.local_addr().unwrap().port();
    let forwards = [
        format!("tcp:127.0.0.1:{tcp_port}-10.0.2.15:7"),
        format!("udp:127.0.0.1:{udp_port}-10.0.2.15:7"),
        format!("tcp:127.0.0.1:{silent_port}-10.0.2.15:8"),
    ];
    let settings = network(true, &forwards);
    let taken = Switch::start(&settings).err().unwrap();
    assert!(taken.to_string().contains("déjà"), "{taken}");
    drop((tcp, silent, udp));

    let switch = Switch::start(&settings).unwrap();
    let server = Client::on(plug(&switch), 1);
    assert_eq!(server.address, GUEST);
    let stop = Arc::<AtomicBool>::default();
    let stopped = stop.clone();
    let server = thread::spawn(move || echo(server, stopped));

    // D'une VM à l'autre.
    let mut client = Client::on(plug(&switch), 2);
    assert_eq!(client.address, Ipv4Addr::new(10, 0, 2, 16));
    let handle = client.connect(GUEST, 7, 43_000);
    let mut sent = false;
    client.wait(|sockets| {
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        if socket.can_send() && !sent {
            socket.send_slice(b"voisine").unwrap();
            sent = true;
        }
        (socket.recv_queue() == 7).then_some(())
    });

    // Du PC à la VM.
    let datagrams = UdpSocket::bind("127.0.0.1:0").unwrap();
    datagrams.set_read_timeout(Some(TIMEOUT)).unwrap();
    datagrams.connect(("127.0.0.1", udp_port)).unwrap();
    datagrams.send(b"bonjour").unwrap();
    let mut reply = [0; 16];
    let len = datagrams.recv(&mut reply).unwrap();
    assert_eq!(&reply[..len], b"bonjour");

    let data: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
    let mut stream = TcpStream::connect(("127.0.0.1", tcp_port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let expected = data.clone();
    let writer = thread::spawn(move || {
        writer.write_all(&data).unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();
    });
    let mut received = Vec::new();
    stream.read_to_end(&mut received).unwrap();
    writer.join().unwrap();
    assert!(received == expected);

    // Port où la VM n'écoute pas.
    let mut refused = TcpStream::connect(("127.0.0.1", silent_port)).unwrap();
    refused.set_read_timeout(Some(TIMEOUT)).unwrap();
    assert!(matches!(refused.read(&mut [0]), Ok(0) | Err(_)));

    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(switch.leases().len(), 2);
    drop(switch);
    // Le port est libre dès l'arrêt.
    TcpListener::bind(("127.0.0.1", tcp_port)).unwrap();
}

#[test]
fn internal_networks_lead_nowhere_else() {
    let switch = Switch::start(&network(false, &[])).unwrap();
    assert!(SwitchPort::connect(switch.address(), &"0".repeat(crate::KEY_LEN)).is_err());
    let mut client = Client::on(plug(&switch), 1);
    assert_eq!(client.router, None);
    let handle = client.connect(GATEWAY, 80, 44_000);
    client.wait(|sockets| {
        let state = sockets.get::<tcp::Socket>(handle).state();
        assert_ne!(state, tcp::State::Established);
        (state == tcp::State::Closed).then_some(())
    });

    // Sans routeur, les trames passent telles quelles entre les VM.
    let bare = Switch::start(&NetworkSettings {
        dhcp: None,
        ..network(false, &[])
    })
    .unwrap();
    let [mut first, mut second, mut third] = [(); 3].map(|()| plug(&bare));
    let (tx, wake) = channel();
    for port in [&mut first, &mut second, &mut third] {
        let tx = tx.clone();
        let notify = move || {
            let _ = tx.send(());
        };
        port.start(Box::new(notify)).unwrap();
    }
    let frame = |to: u8, from: u8| [[to; 6], [from; 6], [9; 6]].concat();
    let exchange = |sender: &mut SwitchPort, frame: Vec<u8>, copies: usize| {
        sender.send(frame);
        for _ in 0..copies {
            wake.recv_timeout(TIMEOUT).unwrap();
        }
    };
    exchange(&mut first, frame(0xFF, 2), 2);
    assert_eq!(second.receive(), Some(frame(0xFF, 2)));
    assert_eq!(third.receive(), Some(frame(0xFF, 2)));
    exchange(&mut second, frame(2, 4), 1);
    assert_eq!(first.receive(), Some(frame(2, 4)));
    assert_eq!(third.receive(), None, "adresse déjà apprise");
}

#[test]
fn a_tap_replaces_the_router() {
    let (tx, from_guest) = channel();
    let switch = Switch::tapped(move |frame| tx.send(frame).unwrap()).unwrap();
    let mut guest = plug(&switch);
    let (wake, woken) = channel();
    let notify = move || {
        let _ = wake.send(());
    };
    guest.start(Box::new(notify)).unwrap();
    let frame = |to: u8, from: u8| [[to; 6], [from; 6], [9; 6]].concat();
    guest.send(frame(0xFF, 2));
    assert_eq!(from_guest.recv_timeout(TIMEOUT), Ok(frame(0xFF, 2)));
    switch.tap().send(frame(2, 4));
    woken.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(guest.receive(), Some(frame(2, 4)));
}
