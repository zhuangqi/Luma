use super::*;
use tempfile::tempdir;
static DISCOVERY: Mutex<()> = Mutex::new(());

fn core(path: &Path, name: &str) -> Arc<Shared> {
    Arc::new(Shared {
        vault: Default::default(),
        changed: Default::default(),
        model: Mutex::new(Model {
            open: true,
            progress: -1,
            local: name.into(),
            ..Default::default()
        }),
        dir: path.into(),
        inbox: path.join("downloads"),
        notify: Box::new(|| {}),
        stop: AtomicBool::new(false),
        disabled: AtomicBool::new(false),
        serial: AtomicUsize::new(1),
        pair_slot: Mutex::new(()),
    })
}
fn exchange(
    a: &Arc<Shared>,
    b: &Arc<Shared>,
    ka: &Identity,
    kb: &Identity,
    pin: String,
    body: Option<Payload>,
    pair_ready: bool,
) -> (io::Result<String>, io::Result<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = Endpoint {
        addrs: vec![socket.local_addr().unwrap()],
        name: "Mac".into(),
        service: String::new(),
        pair_ready,
    };
    thread::scope(|s| {
        let remote = s.spawn(|| b.incoming(kb, socket.accept().unwrap().0));
        let cancelled = a.model.lock().unwrap().send_flag(&pin);
        let mut job = Job {
            cancelled: cancelled.clone(),
            id: pin,
            body,
            peer,
            bytes: 0,
        };
        let result = if let Some(body) = job.body.take() {
            let v = a.vault.get().unwrap();
            let t = v.prepare(&job.id, body, &job.cancelled).unwrap();
            let result = a.send_stream(ka, &job, Some(&t), v.load(&t).unwrap());
            v.remove(&t);
            result
        } else {
            a.outgoing(ka, job)
        };
        a.model.lock().unwrap().finish_job(&cancelled, 0);
        (result, remote.join().unwrap())
    })
}
#[test]
fn mutual_tls_pair_deliver_revoke() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let a = core(left.path(), "PC");
    let b = core(right.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    a.vault.set(Vault::new(&a.dir, &ka).unwrap()).ok().unwrap();
    b.vault.set(Vault::new(&b.dir, &kb).unwrap()).ok().unwrap();
    thread::scope(|s| {
        let check = s.spawn(|| {
            for _ in 0..500 {
                {
                    let x = a.model.lock().unwrap();
                    let y = b.model.lock().unwrap();
                    if let (Some(p), Some(q)) = (&x.pair, &y.pair) {
                        let same = p.prompt.split_once('·').unwrap().1
                            == q.prompt.split_once('·').unwrap().1;
                        p.tx.send(same).unwrap();
                        q.tx.send(same).unwrap();
                        assert!(same);
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("pairing timeout")
        });
        let (sent, received) = exchange(&a, &b, &ka, &kb, kb.id(), None, false);
        sent.unwrap();
        received.unwrap();
        check.join().unwrap();
    });
    let text = "你好 👋\nMac ⇄ PC";
    let (sent, received) = exchange(
        &a,
        &b,
        &ka,
        &kb,
        kb.id(),
        Some(Payload::Text(text.into())),
        true,
    );
    sent.unwrap();
    received.unwrap();
    assert_eq!(b.model.lock().unwrap().texts[0].1, text);
    let file = right.path().join("测试.bin");
    let size = std::env::var("LUMA_TEST_MIB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(2)
        * 1024
        * 1024
        + 7;
    fs::File::create(&file).unwrap().set_len(size).unwrap();
    let now = Instant::now();
    let (sent, received) = exchange(
        &b,
        &a,
        &kb,
        &ka,
        ka.id(),
        Some(Payload::Paths(vec![file])),
        true,
    );
    sent.unwrap();
    received.unwrap();
    assert_eq!(fs::metadata(a.inbox.join("测试.bin")).unwrap().len(), size);
    eprintln!(
        "loopback {:.1} MB/s",
        size as f64 / now.elapsed().as_secs_f64() / 1e6
    );
    b.edit(|t| {
        t.known.clear();
        Ok(())
    })
    .unwrap();
    // Simulate discovery pointing an existing pin to the wrong endpoint.
    a.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(ka.id(), "wrong".into());
    for pin in [kb.id(), ka.id()] {
        let (sent, received) = exchange(
            &a,
            &b,
            &ka,
            &kb,
            pin,
            Some(Payload::Text("private".into())),
            true,
        );
        assert!(sent.is_err() && received.is_err());
    }
    assert_eq!(b.model.lock().unwrap().texts.len(), 1);
}
#[test]
fn directories_collision_and_bad_digest() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("📁");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    fs::write(root.join("a.txt"), "hello").unwrap();
    let mut data = Vec::new();
    let mut report = |_: &str, _, _, _| Ok(());
    Pump::new(&mut report)
        .send(&mut data, Payload::Paths(vec![root]))
        .unwrap();
    let receipt = Pump::new(&mut report)
        .receive(&mut &data[..], dir.path())
        .unwrap();
    assert_eq!(receipt.items, 3);
    assert_eq!(receipt.single_item().as_deref(), Some("📁 (1)"));
    assert_eq!(receipt.message("Mac"), "已收到 · 📁 (1)");
    assert!(dir.path().join("📁 (1)/empty").is_dir());
    assert_eq!(fs::read(dir.path().join("📁 (1)/a.txt")).unwrap(), b"hello");
    let mut image = vec![];
    Pump::new(&mut report)
        .send(&mut image, Payload::Image(vec![17; 4096]))
        .unwrap();
    image[100] ^= 1;
    assert!(Pump::new(&mut report)
        .receive(&mut &image[..], dir.path())
        .is_err());
    assert!(!dir.path().join("Luma.png").exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    image[100] ^= 1;
    fs::write(dir.path().join("Luma.png"), b"existing").unwrap();
    assert!(Pump::new(&mut report)
        .receive(&mut &image[..2048], dir.path())
        .is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    Pump::new(&mut report)
        .receive(&mut &image[..], dir.path())
        .unwrap();
    assert_eq!(fs::read(dir.path().join("Luma.png")).unwrap(), b"existing");
    assert_eq!(
        fs::read(dir.path().join("Luma (1).png")).unwrap(),
        vec![17; 4096]
    );
}

#[test]
fn text_resume_matches_the_original_frame_at_every_offset() {
    let text = "你好\nMac ⇄ PC 👋";
    let mut original = vec![];
    for frame in [br#""Text""#.as_slice(), text.as_bytes(), br#""Done""#] {
        write_frame(&mut original, frame).unwrap();
    }
    let plan = Plan::prepare(Payload::Text(text.into()), || Ok(())).unwrap();
    let mut report = |_: &str, _, _, _| Ok(());
    let mut pump = Pump::new(&mut report);
    for offset in 0..=original.len() {
        let mut part = vec![];
        pump.send_from(&mut part, &plan, offset as u64).unwrap();
        assert_eq!(part, &original[offset..]);
    }
    assert!(pump
        .send_from(&mut io::sink(), &plan, original.len() as u64 + 1)
        .is_err());
}
#[test]
fn receipt_counts_top_level_items_and_reads_old_checkpoints() {
    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let folder = src.path().join("folder");
    let file = src.path().join("file");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("child"), b"child").unwrap();
    fs::write(&file, b"file").unwrap();
    let mut data = Vec::new();
    let mut report = |_: &str, _, _, _| Ok(());
    let mut pump = Pump::new(&mut report);
    pump.send(&mut data, Payload::Paths(vec![folder, file]))
        .unwrap();
    let receipt = pump.receive(&mut &data[..], dst.path()).unwrap();
    assert_eq!(receipt.items, 3);
    assert_eq!(receipt.single_item(), None);
    assert_eq!(receipt.message("PC"), "已收到 2 个项目 · PC");
    let old: Receipt = serde_json::from_str(r#"{"first":"folder","items":3,"text":null}"#).unwrap();
    assert_eq!(old.single_item(), None);
    assert_eq!(old.message("PC"), "已收到来自 PC 的文件");
}
#[test]
fn hostile_names_and_lengths() {
    let dir = tempdir().unwrap();
    for name in [
        "../evil",
        "/tmp/evil",
        "C:\\bad",
        "NUL.log",
        "..",
        "file:stream",
        "prn",
        "COM1",
        "a\u{202e}txt",
        "x.",
    ] {
        let mut bytes = vec![];
        write_frame(
            &mut bytes,
            &serde_json::to_vec(&serde_json::json!({"Folder":name})).unwrap(),
        )
        .unwrap();
        assert!(Pump::new(&mut |_, _, _, _| Ok(()))
            .receive(&mut &bytes[..], dir.path())
            .is_err());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(read_frame(&mut &u32::MAX.to_be_bytes()[..], 1024).is_err());
}

#[test]
#[ignore = "requires multicast support on the local loopback interface"]
fn discover_pair_queue_and_disconnect() {
    let _lock = DISCOVERY.lock().unwrap_or_else(|e| e.into_inner());
    let l = tempdir().unwrap();
    let r = tempdir().unwrap();
    let make = |dir: &Path| Hub::start(dir.into(), dir.join("inbox"), || {});
    let a = make(l.path());
    let b = make(r.path());
    let wait = |f: &dyn Fn() -> bool| {
        for _ in 0..240 {
            if f() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "timeout: {} / {}",
            serde_json::to_string(&a.view()).unwrap(),
            serde_json::to_string(&b.view()).unwrap()
        )
    };
    a.panel(true);
    b.panel(true);
    wait(&|| a.view().peers.len() == 1 && b.view().peers.len() == 1);
    assert!(a.send(Payload::Text("not trusted".into())).is_err());
    let peer = a.view().peers[0].id.clone();
    assert!(a.shared.model.lock().unwrap().peers[&peer].pair_ready);
    a.pair(&peer).unwrap();
    wait(&|| a.view().token != 0 && b.view().token != 0);
    a.confirm(a.view().token, true);
    b.confirm(b.view().token, false);
    wait(&|| a.view().pending == 0 && b.view().token == 0);
    assert!(a.view().target.is_empty() && b.view().target.is_empty());
    a.pair(&peer).unwrap();
    wait(&|| a.view().token != 0 && b.view().token != 0);
    assert_eq!(a.view().prompt, b.view().prompt);
    a.confirm(a.view().token, true);
    b.confirm(b.view().token, true);
    wait(&|| a.view().target == peer && !b.view().target.is_empty());
    for i in 0..8 {
        a.send(Payload::Text(format!("队列 {i}"))).unwrap()
    }
    wait(&|| b.view().texts == 8 && a.view().pending == 0);
    for i in 0..8 {
        assert_eq!(b.text().unwrap(), format!("队列 {i}"));
        b.copied()
    }
    b.send(Payload::Image(vec![42; 128])).unwrap();
    wait(&|| l.path().join("inbox/Luma.png").is_file());
    // Hold an image conversion open. Text must bypass it, and cancelling the
    // active job must invalidate any buffered files without closing the inbox.
    static ENCODING: AtomicBool = AtomicBool::new(false);
    a.send(Payload::bitmap(vec![1], |_| {
        ENCODING.store(true, SeqCst);
        for _ in 0..500 {
            if !ENCODING.load(SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(vec![1])
    }))
    .unwrap();
    wait(&|| ENCODING.load(SeqCst));
    a.send(Payload::Image(vec![3; 20])).unwrap();
    a.send(Payload::Text("urgent".into())).unwrap();
    wait(&|| b.view().texts == 1 && a.view().pending == 2);
    assert_eq!(b.text().as_deref(), Some("urgent"));
    a.cancel();
    ENCODING.store(false, SeqCst);
    wait(&|| a.view().pending == 0);
    assert!(!r.path().join("inbox/Luma.png").exists());
    a.select(&peer, true).unwrap();
    assert!(a.send(Payload::Text("revoked".into())).is_err());
}

// Terminate a real TLS connection at a deliberately unaligned byte boundary,
// then move the sender to a new address as a fresh mDNS resolution would.
fn proxy(client: TcpStream, server: TcpStream, interruption: Option<(u64, &Shared)>) -> u64 {
    let limit = interruption.map_or(u64::MAX, |(at, _)| at);
    let idle = Duration::from_secs(10);
    client.set_read_timeout(Some(idle)).unwrap();
    client.set_write_timeout(Some(idle)).unwrap();
    server.set_write_timeout(Some(idle)).unwrap();
    // A cross-thread shutdown need not wake a pending WinSock read. Once we
    // cut the data stream, release the reverse relay promptly instead of
    // spending almost the entire test lease waiting for a socket timeout.
    server
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let cut = AtomicBool::new(false);
    thread::scope(|pool| {
        pool.spawn(|| {
            let mut buf = [0; 8192];
            let mut last = Instant::now();
            while !cut.load(SeqCst) && last.elapsed() < idle {
                match (&server).read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if (&client).write_all(&buf[..n]).is_err() {
                            break;
                        }
                        last = Instant::now();
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::TimedOut
                                | io::ErrorKind::WouldBlock
                                | io::ErrorKind::Interrupted
                        ) => {}
                    Err(_) => break,
                }
            }
            let _ = client.shutdown(Shutdown::Both);
        });
        let bytes = io::copy(&mut (&client).take(limit), &mut &server).unwrap_or_default();
        if let Some((at, receiver)) = interruption {
            if bytes == at {
                // A full shutdown can reset the connection with unread ACKs
                // and discard data still in the socket buffer. Send EOF at the
                // chosen byte boundary and relay ACKs until the reader sees it.
                server.shutdown(Shutdown::Write).unwrap();
                let start = Instant::now();
                while !receiver.model.lock().unwrap().waiting && start.elapsed() < idle {
                    thread::sleep(Duration::from_millis(3));
                }
            }
        }
        cut.store(true, SeqCst);
        let _ = server.shutdown(Shutdown::Both);
        let _ = client.shutdown(Shutdown::Both);
        bytes
    })
}
fn listener() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").unwrap()
}
fn accept(l: &TcpListener) -> TcpStream {
    l.set_nonblocking(true).unwrap();
    for _ in 0..1000 {
        if let Ok((s, _)) = l.accept() {
            s.set_nonblocking(false).unwrap();
            return s;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("connection timeout")
}
#[test]
fn resume_twice_after_endpoint_change() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let a = core(left.path(), "PC");
    let b = core(right.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    a.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(kb.id(), "Mac".into());
    b.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(ka.id(), "PC".into());
    let folder = left.path().join("资料");
    fs::create_dir(&folder).unwrap();
    let buf = (0..(32 * 1024 * 1024 + 173))
        .map(|i| (i % 251) as u8)
        .collect::<Vec<_>>();
    fs::write(folder.join("payload.bin"), &buf).unwrap();
    fs::write(left.path().join("first.txt"), "once").unwrap();
    let end = listener();
    let addr = end.local_addr().unwrap();
    let front = listener();
    let peer = Endpoint {
        name: "Mac".into(),
        service: String::new(),
        pair_ready: true,
        addrs: vec![front.local_addr().unwrap()],
    };
    let job = Job {
        id: kb.id(),
        peer: peer.clone(),
        cancelled: a.model.lock().unwrap().send_flag(&kb.id()),
        bytes: 0,
        body: Some(Payload::Paths(vec![left.path().join("first.txt"), folder])),
    };
    thread::scope(|pool| {
        let sending = pool.spawn(|| a.outgoing(&ka, job));
        let mut incoming = Vec::new();
        let mut access = front;
        for cut in [10 * 1024 * 1024 + 117, 9 * 1024 * 1024 + 811] {
            let client = accept(&access);
            let server = TcpStream::connect(addr).unwrap();
            let wire = accept(&end);
            let (receiver, keys) = (&b, &kb);
            incoming.push(pool.spawn(move || receiver.incoming(keys, wire)));
            assert_eq!(proxy(client, server, Some((cut, &b))), cut);
            drop(access);
            for _ in 0..500 {
                if a.model.lock().unwrap().waiting && b.model.lock().unwrap().waiting {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            assert!(a.model.lock().unwrap().waiting);
            assert!(b.model.lock().unwrap().waiting);
            assert!(!b.inbox.join("资料/payload.bin").exists());
            access = listener();
            let mut next = peer.clone();
            next.addrs = vec![access.local_addr().unwrap()];
            a.model.lock().unwrap().peers.insert(kb.id(), next);
            a.changed.notify_all();
        }
        let client = accept(&access);
        let server = TcpStream::connect(addr).unwrap();
        let wire = accept(&end);
        let relay = pool.spawn(|| proxy(client, server, None));
        b.incoming(&kb, wire).unwrap();
        sending.join().unwrap().unwrap();
        for handler in incoming {
            handler.join().unwrap().unwrap()
        }
        // TLS headers included. A full restart would require over 32 MiB.
        let remaining = relay.join().unwrap();
        eprintln!(
            "last connection: {remaining} wire bytes for {} source bytes",
            buf.len()
        );
        assert!((12 * 1024 * 1024..15 * 1024 * 1024).contains(&remaining));
    });
    assert_eq!(fs::read(b.inbox.join("资料/payload.bin")).unwrap(), buf);
    assert_eq!(fs::read_dir(&b.inbox).unwrap().count(), 2);
    assert_eq!(fs::read_dir(b.inbox.join("资料")).unwrap().count(), 1);
    assert_eq!(fs::read(b.inbox.join("first.txt")).unwrap(), b"once");
}

fn request(socket: SocketAddr, keys: &Identity, op: u8, id: [u8; 16]) -> Session {
    let mut link = keys
        .connect(TcpStream::connect(socket).unwrap(), true)
        .unwrap();
    link.wire.write_all(&[op]).unwrap();
    link.wire.write_all(&id).unwrap();
    link.wire.flush().unwrap();
    link
}
fn response(link: &mut Session) -> u64 {
    let mut bytes = [0; 8];
    link.wire.read_exact(&mut bytes).unwrap();
    u64::from_be_bytes(bytes)
}
#[test]
fn lost_completion_receipt_and_isolated_tokens() {
    let dir = tempdir().unwrap();
    let b = core(dir.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let kc = Identity::generate().unwrap();
    for key in [&ka, &kc] {
        b.model
            .lock()
            .unwrap()
            .trust
            .known
            .insert(key.id(), "PC".into());
    }
    let port = listener();
    let addr = port.local_addr().unwrap();
    let id = [88; 16];
    thread::scope(|pool| {
        let receiver = pool.spawn(|| b.incoming(&kb, accept(&port)));
        let mut link = request(addr, &ka, b'R', id);
        assert_eq!(response(&mut link), 0);
        Pump::new(&mut |_, _, _, _| Ok(()))
            .send(&mut *link.wire, Payload::Text("only once".into()))
            .unwrap();
        receiver.join().unwrap().unwrap();
        drop(link); // intentionally discard the final receipt
        for (key, op, want) in [
            (&ka, b'r', u64::MAX),
            (&ka, b'R', u64::MAX),
            (&kc, b'r', u64::MAX - 2),
        ] {
            let handler = pool.spawn(|| b.incoming(&kb, accept(&port)));
            let mut link = request(addr, key, op, id);
            assert_eq!(response(&mut link), want);
            handler.join().unwrap().unwrap();
        }
    });
    assert_eq!(b.model.lock().unwrap().texts.len(), 1);
}
#[test]
fn partial_file_edited_while_offline_is_rejected() {
    let dir = tempdir().unwrap();
    let b = core(dir.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    b.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(ka.id(), "PC".into());
    let port = listener();
    let addr = port.local_addr().unwrap();
    let id = [3; 16];
    thread::scope(|pool| {
        let receive = pool.spawn(|| b.incoming(&kb, accept(&port)));
        let mut link = request(addr, &ka, b'R', id);
        assert_eq!(response(&mut link), 0);
        let mut encoded = vec![];
        Pump::new(&mut |_, _, _, _| Ok(()))
            .send(&mut encoded, Payload::Image(vec![7; 1024 * 1024]))
            .unwrap();
        link.wire.write_all(&encoded[..500000]).unwrap();
        link.wire.flush().unwrap();
        drop(link);
        for _ in 0..500 {
            if b.model.lock().unwrap().waiting {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(b.model.lock().unwrap().waiting);
        let path = fs::read_dir(&b.inbox)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(path.metadata().unwrap().len(), 256 * 1024);
        fs::write(&path, b"changed").unwrap();
        let again = pool.spawn(|| b.incoming(&kb, accept(&port)));
        let mut link = request(addr, &ka, b'r', id);
        assert_eq!(response(&mut link), u64::MAX - 1);
        again.join().unwrap().unwrap();
        assert!(receive.join().unwrap().is_err());
    });
    assert_eq!(fs::read_dir(&b.inbox).unwrap().count(), 0);
}
#[test]
fn cancelled_retry_wakes_and_sends_nothing() {
    let dir = tempdir().unwrap();
    let a = core(dir.path(), "PC");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let port = listener();
    let addr = port.local_addr().unwrap();
    drop(port);
    a.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(kb.id(), "Mac".into());
    let job = Job {
        id: kb.id(),
        peer: Endpoint {
            name: "Mac".into(),
            addrs: vec![addr],
            service: String::new(),
            pair_ready: true,
        },
        cancelled: a.model.lock().unwrap().send_flag(&kb.id()),
        bytes: 1,
        body: Some(Payload::Image(vec![1])),
    };
    let hub = Hub {
        shared: a.clone(),
        tx: mpsc::sync_channel(1).0,
        text_tx: mpsc::sync_channel(1).0,
    };
    thread::scope(|s| {
        let sending = s.spawn(|| a.outgoing(&ka, job));
        for _ in 0..500 {
            if a.model.lock().unwrap().waiting {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(a.model.lock().unwrap().waiting);
        hub.cancel();
        let port = listener();
        a.model.lock().unwrap().peers.insert(
            kb.id(),
            Endpoint {
                name: "Mac".into(),
                addrs: vec![port.local_addr().unwrap()],
                service: String::new(),
                pair_ready: true,
            },
        );
        a.changed.notify_all();
        assert_eq!(sending.join().unwrap().unwrap_err().to_string(), "已取消");
        port.set_nonblocking(true).unwrap();
        assert_eq!(port.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    })
}
#[test]
fn changed_source_does_not_release_digest() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("movie.bin");
    fs::write(&file, vec![7; 400_000]).unwrap();
    let mut encoded = vec![];
    let mut change = |_: &str, _, _, _| {
        fs::OpenOptions::new()
            .append(true)
            .open(&file)?
            .write_all(b"additional data")
    };
    let result = Pump::new(&mut change).send(&mut encoded, Payload::Paths(vec![file.clone()]));
    assert!(result.unwrap_err().to_string().contains("源文件已更改"));
    assert!(Pump::new(&mut |_, _, _, _| Ok(()))
        .receive(&mut &encoded[..], dir.path())
        .is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn either_side_can_discard_a_paused_file() {
    let dir = tempdir().unwrap();
    let b = core(dir.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    b.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(ka.id(), "PC".into());
    let hub = Hub {
        shared: b.clone(),
        tx: mpsc::sync_channel(1).0,
        text_tx: mpsc::sync_channel(1).0,
    };
    let port = listener();
    let addr = port.local_addr().unwrap();
    for (id, remote) in [([11; 16], false), ([12; 16], true)] {
        thread::scope(|pool| {
            let receive = pool.spawn(|| b.incoming(&kb, accept(&port)));
            let mut link = request(addr, &ka, b'R', id);
            assert_eq!(response(&mut link), 0);
            write_frame(&mut *link.wire, br#"{"File":["unfinished.png",1000000]}"#).unwrap();
            link.wire.write_all(&[42; 2048]).unwrap();
            link.wire.flush().unwrap();
            drop(link);
            for _ in 0..500 {
                if hub.view().waiting {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(hub.view().waiting);
            assert_eq!(fs::read_dir(&b.inbox).unwrap().count(), 1);
            if remote {
                let cancel = pool.spawn(|| b.incoming(&kb, accept(&port)));
                resume::send_cancel(&ka, &kb.id(), addr, id).unwrap();
                cancel.join().unwrap().unwrap();
            } else {
                hub.cancel();
            }
            assert!(receive.join().unwrap().is_err());
            assert!(!hub.view().waiting);
            assert_eq!(hub.view().progress, -1);
            assert_eq!(fs::read_dir(&b.inbox).unwrap().count(), 0);
            let again = pool.spawn(|| b.incoming(&kb, accept(&port)));
            let mut link = request(addr, &ka, b'r', id);
            assert_eq!(response(&mut link), u64::MAX - 1);
            again.join().unwrap().unwrap();
        });
    }
}

#[test]
fn resumes_same_address_without_discovery_notification() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let a = core(left.path(), "PC");
    let b = core(right.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    a.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(kb.id(), "Mac".into());
    b.model
        .lock()
        .unwrap()
        .trust
        .known
        .insert(ka.id(), "PC".into());
    let access = listener();
    let end = listener();
    let bytes = vec![73; 4 * 1024 * 1024 + 47];
    let job = Job {
        id: kb.id(),
        peer: Endpoint {
            name: "Mac".into(),
            addrs: vec![access.local_addr().unwrap()],
            service: String::new(),
            pair_ready: true,
        },
        cancelled: a.model.lock().unwrap().send_flag(&kb.id()),
        bytes: bytes.len(),
        body: Some(Payload::Image(bytes.clone())),
    };
    thread::scope(|pool| {
        let sending = pool.spawn(|| a.outgoing(&ka, job));
        let receiving = pool.spawn(|| b.incoming(&kb, accept(&end)));
        let first = accept(&access);
        let other = TcpStream::connect(end.local_addr().unwrap()).unwrap();
        assert_eq!(proxy(first, other, Some((1_500_000, &b))), 1_500_000);
        // First automatic retry fails as well. No discovery or network change
        // signal is delivered to the sender throughout this test.
        let retry = accept(&access);
        assert!(a.model.lock().unwrap().waiting);
        retry.shutdown(Shutdown::Both).unwrap();
        drop(retry);
        let restored = accept(&access);
        let server = TcpStream::connect(end.local_addr().unwrap()).unwrap();
        let relay = pool.spawn(|| proxy(restored, server, None));
        b.incoming(&kb, accept(&end)).unwrap();
        sending.join().unwrap().unwrap();
        receiving.join().unwrap().unwrap();
        assert!((2_600_000..2_900_000).contains(&relay.join().unwrap()));
    });
    assert_eq!(fs::read(b.inbox.join("Luma.png")).unwrap(), bytes);
}

mod isolation;
mod persistence;

#[test]
fn simultaneous_pairing_shows_one_shared_code() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let a = core(left.path(), "PC");
    let b = core(right.path(), "Mac");
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let start = std::sync::Barrier::new(2);
    thread::scope(|s| {
        let ab = s.spawn(|| {
            start.wait();
            exchange(&a, &b, &ka, &kb, kb.id(), None, true)
        });
        let ba = s.spawn(|| {
            start.wait();
            exchange(&b, &a, &kb, &ka, ka.id(), None, true)
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let matched = loop {
            {
                let x = a.model.lock().unwrap();
                let y = b.model.lock().unwrap();
                if let (Some(p), Some(q)) = (&x.pair, &y.pair) {
                    let code = |p: &Pair| p.prompt.rsplit_once(" · ").unwrap().1.to_owned();
                    let same = code(p) == code(q);
                    if !same || ab.is_finished() || ba.is_finished() {
                        p.tx.send(same).unwrap();
                        q.tx.send(same).unwrap();
                        break same;
                    }
                }
            }
            if Instant::now() >= deadline {
                a.disconnect(Scope::All);
                b.disconnect(Scope::All);
                panic!("crossed pairing requests did not converge");
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert!(matched, "two different pairing codes were displayed");
        let results = [ab.join().unwrap(), ba.join().unwrap()];
        assert_eq!(
            results
                .iter()
                .filter(|(sent, received)| sent.is_ok() && received.is_ok())
                .count(),
            1
        );
    });
    assert_eq!(a.model.lock().unwrap().trust.target, kb.id());
    assert_eq!(b.model.lock().unwrap().trust.target, ka.id());
}
