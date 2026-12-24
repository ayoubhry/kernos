//! Le NAT face à un vrai client TCP/IP (smoltcp) dans le rôle de l'invité, et à
//! des serveurs locaux dans celui d'Internet.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr};
use vmm_devices::{MAX_FRAME_LEN, NetBackend};

use crate::{DNS, GATEWAY, GUEST, UserNetwork};

const TIMEOUT: Duration = Duration::from_secs(20);

struct Cable(UserNetwork);

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut UserNetwork);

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
        Some((Rx(frame), Tx(&mut self.0)))
    }

    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.0))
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
}

impl Client {
    /// Client configuré par DHCP. La passerelle y mène aux serveurs du test.
    fn new() -> Self {
        let loopback = Some(Ipv4Addr::LOCALHOST.into());
        let mut network = UserNetwork::with_gateway_target(loopback).unwrap();
        let (tx, wake) = channel();
        let notify = move || {
            let _ = tx.send(());
        };
        network.start(Box::new(notify)).unwrap();
        let mut cable = Cable(network);
        let mac = HardwareAddress::Ethernet(EthernetAddress([2, 0, 0, 0, 0, 1]));
        let now = smoltcp::time::Instant::now();
        let interface = Interface::new(Config::new(mac), &mut cable, now);
        let mut client = Self {
            cable,
            interface,
            sockets: SocketSet::new(vec![]),
            wake,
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
        assert_eq!(lease.0.address(), GUEST);
        assert_eq!(lease.0.prefix_len(), 24);
        assert_eq!(lease.1, Some(GATEWAY));
        assert_eq!(lease.2, [DNS]);
        client.interface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(lease.0)).unwrap();
        });
        client
            .interface
            .routes_mut()
            .add_default_ipv4_route(GATEWAY)
            .unwrap();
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
