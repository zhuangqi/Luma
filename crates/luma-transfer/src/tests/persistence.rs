use super::*;

pub(super) fn wait_until(what: &str, test: impl Fn() -> bool) {
    let start = Instant::now();
    while !test() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timeout waiting for {what}"
        );
        thread::sleep(Duration::from_millis(3));
    }
}

fn fixture(dir: &Path, local: &Identity, remote: &Identity) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("fixture-identity.json"),
        serde_json::to_vec(local).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("devices.json"),
        serde_json::to_vec(&Trust {
            target: remote.id(),
            known: BTreeMap::from([(remote.id(), "Fixture".into())]),
        })
        .unwrap(),
    )
    .unwrap();
}
fn launch(dir: &Path) -> Hub {
    Hub::start(dir.into(), dir.join("inbox"), || {})
}
fn online(h: &Hub) -> bool {
    h.view().peers.iter().any(|p| p.trusted && p.online)
}

#[test]
#[ignore = "requires multicast support on the local loopback interface"]
fn open_panel_recovers_missed_resolution_and_peer_restart() {
    let _lock = DISCOVERY.lock().unwrap_or_else(|e| e.into_inner());
    let l = tempdir().unwrap();
    let r = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    fixture(l.path(), &ka, &kb);
    fixture(r.path(), &kb, &ka);
    let (tx, rx) = mpsc::channel();
    let a = Hub::start(l.path().into(), l.path().join("inbox"), move || {
        let _ = tx.send(());
    });
    // Consume snapshots only on the host's wake-up, never on a UI timer.
    let expect = |online: bool| {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("missing panel update: online={online}"));
            let v = a.poll(|_| false);
            if v.target == kb.id()
                && v.peers
                    .iter()
                    .any(|p| p.id == v.target && p.trusted && p.online == online)
            {
                break;
            }
        }
    };
    expect(false);
    a.panel(true);
    let b = launch(r.path());
    expect(true);
    // Lose the resolution while the daemon still has the records cached.
    // An unchanged advertisement alone won't emit another ServiceResolved.
    a.shared.model.lock().unwrap().peers.remove(&kb.id());
    expect(true);
    drop(b);
    expect(false);
    let b = launch(r.path());
    expect(true);
    assert_eq!(
        a.shared.model.lock().unwrap().peers[&kb.id()].addrs[0].port(),
        b.shared.model.lock().unwrap().port
    );
    a.send(Payload::Text("reconnected".into())).unwrap();
    wait_until("delivery after rediscovery", || b.view().texts == 1);
}

// The child leaves two running hubs, their sockets, and an unfinished file
// behind without executing any drop handlers. A fresh process must be able
// to rediscover the original peer, reopen the manifest, and seek forward.
#[test]
#[ignore = "requires multicast and a subprocess on loopback"]
fn interrupted_process_restarts_both_hubs() {
    let _lock = DISCOVERY.lock().unwrap_or_else(|e| e.into_inner());
    let root = tempdir().unwrap();
    let dir = std::env::current_dir().unwrap();
    if std::env::var_os("LUMA_TEST_CRASH").is_some() && dir.join(".luma-restart-fixture").exists() {
        let l = dir.join("left");
        let r = dir.join("right");
        let a = launch(&l);
        let b = launch(&r);
        wait_until("child mDNS", || online(&a) && online(&b));
        a.send(Payload::Text("未复制的文本 🐈".into())).unwrap();
        wait_until("unread text", || {
            b.view().texts == 1 && a.view().pending == 0
        });
        a.send(Payload::Paths(vec![l.join("first.txt"), l.join("nested")]))
            .unwrap();
        a.send(Payload::Image(vec![19; 32768])).unwrap();
        wait_until("queued both", || {
            a.shared.model.lock().unwrap().preparing == 0
        });
        let trust = a.shared.model.lock().unwrap().trust.clone();
        let jobs = a
            .shared
            .vault
            .get()
            .unwrap()
            .queue(&trust, &a.shared.inbox)
            .unwrap()
            .jobs;
        assert_eq!(jobs.len(), 2);
        let key = (b.view().target, jobs[0].token);
        let v = b.shared.vault.get().unwrap();
        wait_until(
            "checkpoint",
            || matches!(v.get(&key),Ok(Some(Record::Open(cp))) if cp.cursor>4*1024*1024),
        );
        std::process::exit(17);
    }
    let dir = root.path();
    fs::write(dir.join(".luma-restart-fixture"), b"1").unwrap();
    let l = dir.join("left");
    let r = dir.join("right");
    let (ka, kb) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    fixture(&l, &ka, &kb);
    fixture(&r, &kb, &ka);
    let src = l.join("nested/测试.dat");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(l.join("first.txt"), b"delivered once").unwrap();
    let data: Vec<u8> = (0..80 * 1024 * 1024 + 119)
        .map(|i| (i % 199) as u8)
        .collect();
    fs::write(&src, &data).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(dir)
        .env("LUMA_TEST_CRASH", "1")
        .args([
            "--exact",
            "tests::persistence::interrupted_process_restarts_both_hubs",
            "--ignored",
            "--nocapture",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(17));
    let inbox = r.join("inbox");
    assert!(inbox.join("first.txt").is_file());
    assert!(!inbox.join("nested/测试.dat").is_file());
    fs::remove_file(l.join("first.txt")).unwrap(); // completed sources aren't reopened
    fs::write(l.join("nested/late.txt"), b"never queued").unwrap(); // no second directory walk
    let a = launch(&l);
    wait_until("pending queue", || {
        a.view().pending == 2 && a.view().waiting
    });
    let b = launch(&r);
    wait_until("cold resume", || {
        a.view().pending == 0 && online(&a) && online(&b)
    });
    let offset = a.shared.model.lock().unwrap().resumed_at;
    eprintln!("restarted at {offset} bytes, source {} bytes", data.len());
    assert!(offset > 4 * 1024 * 1024 && offset < data.len() as u64);
    b.poll_notice(|_| panic!("restored text must not overwrite the clipboard"));
    assert_eq!(b.text().as_deref(), Some("未复制的文本 🐈"));
    b.copied();
    assert_eq!(
        fs::read(inbox.join("first.txt")).unwrap(),
        b"delivered once"
    );
    assert_eq!(fs::read(inbox.join("Luma.png")).unwrap(), vec![19; 32768]);
    assert!(fs::read(inbox.join("nested/测试.dat")).unwrap() == data);
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 3);
    assert_eq!(fs::read_dir(inbox.join("nested")).unwrap().count(), 1);
    drop(a);
    drop(b);
    let a = launch(&l);
    let b = launch(&r);
    wait_until("second launch", || {
        !a.view().local.is_empty() && !b.view().local.is_empty()
    });
    assert_eq!(a.view().pending, 0);
    assert_eq!(b.view().texts, 0);
    assert!(!b.view().waiting);
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 3);
}

pub(super) fn durable(dir: &Path, key: &Identity, peer: &Identity) -> Hub {
    let shared = core(dir, "fixture");
    shared
        .vault
        .set(Vault::new(dir, key).unwrap())
        .ok()
        .unwrap();
    shared
        .edit(|trust| {
            trust.known.insert(peer.id(), "remote".into());
            trust.target = peer.id();
            Ok(())
        })
        .unwrap();
    Hub {
        shared,
        tx: mpsc::sync_channel(1).0,
        text_tx: mpsc::sync_channel(1).0,
    }
}

#[test]
fn clipboard_only_consumes_fresh_successful_deliveries() {
    let l = tempdir().unwrap();
    let r = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let a = durable(l.path(), &ka, &kb);
    let b = durable(r.path(), &kb, &ka);
    let send = |text: &str| {
        let (sent, received) = exchange(
            &a.shared,
            &b.shared,
            &ka,
            &kb,
            kb.id(),
            Some(Payload::Text(text.into())),
            true,
        );
        sent.unwrap();
        received.unwrap();
    };
    send("手动复制");
    assert!(b.poll_notice(|_| false).contains("打开快传"));
    b.poll_notice(|_| panic!("do not retry a failed copy on refresh"));
    send("你好 👋\nMac ⇄ PC");
    let notice = b.poll_notice(|text| {
        assert_eq!(text, "你好 👋\nMac ⇄ PC");
        send("下一条");
        true
    });
    assert!(notice.contains("可直接粘贴"));
    assert!(b
        .poll_notice(|text| text == "下一条")
        .contains("可直接粘贴"));
    b.poll_notice(|_| panic!("do not copy twice"));
    assert_eq!(b.view().texts, 1);
    assert_eq!(b.text().as_deref(), Some("手动复制"));
    let trust = b.shared.model.lock().unwrap().trust.clone();
    let vault = b.shared.vault.get().unwrap();
    let saved = vault.queue(&trust, &b.shared.inbox).unwrap();
    assert_eq!(saved.texts.len(), 1);
    assert_eq!(saved.texts[0].1, "手动复制");
    b.copied();
    assert!(vault
        .queue(&trust, &b.shared.inbox)
        .unwrap()
        .texts
        .is_empty());
}

#[test]
fn restart_only_receiver_behind_live_window() {
    one_restart(false, true)
}
#[test]
fn restart_only_sender_with_live_receiver() {
    one_restart(true, false)
}

#[test]
fn clean_receiver_quit_commits_last_verified_segment() {
    one_restart(false, false)
}
fn one_restart(sender: bool, crash: bool) {
    let l = tempdir().unwrap();
    let r = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let a = durable(l.path(), &ka, &kb);
    let b = durable(r.path(), &kb, &ka);
    let source = l.path().join("video.bin");
    let data = (0..40 * 1024 * 1024 + 77)
        .map(|i| (i % 241) as u8)
        .collect::<Vec<_>>();
    fs::write(&source, &data).unwrap();
    let av = a.shared.clone();
    let bv = b.shared.clone();
    let t = av
        .vault
        .get()
        .unwrap()
        .prepare(
            &kb.id(),
            Payload::Paths(vec![source]),
            &AtomicBool::new(false),
        )
        .unwrap();
    let front = listener();
    let end = listener();
    let addr = end.local_addr().unwrap();
    let job = Job {
        id: kb.id(),
        cancelled: a.shared.model.lock().unwrap().send_flag(&kb.id()),
        bytes: 0,
        body: None,
        peer: Endpoint {
            addrs: vec![front.local_addr().unwrap()],
            service: String::new(),
            pair_ready: true,
            name: "Mac".into(),
        },
    };
    let send = |s: &Shared| {
        let v = s.vault.get().unwrap();
        let trust = s.model.lock().unwrap().trust.clone();
        let restored = v.queue(&trust, &s.inbox).unwrap().jobs.pop().unwrap();
        assert_eq!(restored.token, t.token);
        s.send_stream(&ka, &job, Some(&restored), v.load(&restored).unwrap())
    };
    thread::scope(|pool| {
        let sent = pool.spawn(|| send(&av));
        let receive = pool.spawn(|| bv.incoming(&kb, accept(&end)));
        let cut = 30 * 1024 * 1024 + 357;
        assert_eq!(
            proxy(
                accept(&front),
                TcpStream::connect(addr).unwrap(),
                Some((cut, &bv))
            ),
            cut
        );
        wait_until("both paused", || a.view().waiting && b.view().waiting);
        let key = (ka.id(), t.token);
        let Some(Record::Open(cp)) = bv.vault.get().unwrap().get(&key).unwrap() else {
            panic!("missing checkpoint")
        };
        assert!(cp.cursor > 4 * 1024 * 1024 && cp.cursor < cut - 8 * 1024 * 1024);
        if sender {
            drop(a);
            assert!(sent.join().unwrap().is_err());
            let a = durable(l.path(), &ka, &kb);
            let new = pool.spawn(|| bv.incoming(&kb, accept(&end)));
            let relay =
                pool.spawn(|| proxy(accept(&front), TcpStream::connect(addr).unwrap(), None));
            send(&a.shared).unwrap();
            new.join().unwrap().unwrap();
            receive.join().unwrap().unwrap();
            let bytes = relay.join().unwrap();
            assert!(
                (9 * 1024 * 1024..12 * 1024 * 1024).contains(&bytes),
                "resent {bytes}"
            );
        } else {
            drop(b);
            assert!(receive.join().unwrap().is_err());
            let Some(Record::Open(latest)) = bv.vault.get().unwrap().get(&key).unwrap() else {
                panic!("no exit checkpoint")
            };
            assert!(latest.cursor > cp.cursor && latest.cursor > cut - 4 * 1024 * 1024);
            let expected = if crash {
                // Simulate a process without the orderly-exit update. The
                // sender has already evicted this prefix from its 8 MiB window.
                let older = cp.cursor;
                bv.vault.get().unwrap().put(&key, Record::Open(cp)).unwrap();
                older
            } else {
                latest.cursor
            };
            let b = durable(r.path(), &kb, &ka);
            let relay =
                pool.spawn(|| proxy(accept(&front), TcpStream::connect(addr).unwrap(), None));
            av.changed.notify_all();
            b.shared.incoming(&kb, accept(&end)).unwrap();
            sent.join().unwrap().unwrap();
            let bytes = relay.join().unwrap();
            let offset = av.model.lock().unwrap().resumed_at;
            assert_eq!(offset, expected);
            assert!(
                (data.len() as u64 - expected..data.len() as u64 - expected + 2 * 1024 * 1024)
                    .contains(&bytes),
                "resent {bytes}"
            );
        }
        assert!(fs::read(bv.inbox.join("video.bin")).unwrap() == data);
        assert_eq!(fs::read_dir(&bv.inbox).unwrap().count(), 1);
        assert!(matches!(
            bv.vault.get().unwrap().get(&key).unwrap(),
            Some(Record::Closed(resume::DONE))
        ));
    })
}

#[test]
#[ignore = "requires mDNS on the loopback interface"]
fn exit_drains_pending_jobs_and_cancel_survives_restart() {
    let _lock = DISCOVERY.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let dir = dir.path();
    fixture(dir, &local, &peer);
    let file = dir.join("private file.txt");
    fs::write(&file, "do not copy into metadata").unwrap();
    let hub = launch(dir);
    wait_until("ready", || !hub.view().local.is_empty());
    hub.shared.model.lock().unwrap().peers.insert(
        peer.id(),
        Endpoint {
            name: "offline".into(),
            service: "offline".into(),
            pair_ready: true,
            addrs: vec![],
        },
    );
    let msg = "不要在存储里找到这句话";
    hub.send(Payload::Image(vec![42; 4096])).unwrap();
    hub.send(Payload::Text(msg.into())).unwrap();
    hub.send(Payload::Paths(vec![file])).unwrap();
    drop(hub); // no waiting for preparation or a first connection
    let vault = Vault::new(dir, &local).unwrap();
    let wrong_key = Vault::new(dir, &peer).unwrap();
    let trust: Trust =
        serde_json::from_slice(&fs::read(dir.join("devices.json")).unwrap()).unwrap();
    let jobs = vault.queue(&trust, dir).unwrap().jobs;
    assert_eq!(jobs.len(), 3);
    for ticket in &jobs {
        assert!(wrong_key.load(ticket).is_err());
        let body = vault.load(ticket).unwrap();
        if ticket.text {
            assert!(matches!(body,Plan::Text(t) if t==msg.as_bytes()))
        }
    }
    for record in fs::read_dir(dir.join("Resume-v1")).unwrap() {
        let bytes = fs::read(record.unwrap().path()).unwrap();
        assert!(!bytes.windows(msg.len()).any(|w| w == msg.as_bytes()));
        assert!(!bytes.windows(12).any(|w| w == b"private file"));
    }
    let hub = launch(dir);
    wait_until("offline queue", || {
        hub.view().waiting && hub.view().pending == 3
    });
    hub.cancel();
    drop(hub);
    assert!(vault.queue(&trust, dir).unwrap().jobs.is_empty());
    let hub = launch(dir);
    wait_until("relaunch", || !hub.view().local.is_empty());
    assert_eq!(hub.view().pending, 0);
    // The legacy purge action must also stop listening while its handle lives.
    let port = hub.shared.model.lock().unwrap().port;
    assert_ne!(port, 0);
    hub.disable();
    wait_until("listener closed", || {
        hub.shared.model.lock().unwrap().port == 0
    });
    assert_eq!(hub.view().target, peer.id());
}

struct Interrupted<'a> {
    data: io::Cursor<&'a [u8]>,
    saved: Checkpoint,
    quit: bool,
}
impl Read for Interrupted<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.data.read(b)
    }
}
impl InboxStream for Interrupted<'_> {
    fn initial(&mut self) -> Checkpoint {
        self.saved.clone()
    }
    fn position(&self) -> u64 {
        self.data.position()
    }
    fn persist(&mut self, cp: &Checkpoint) -> io::Result<()> {
        self.saved = cp.clone();
        Ok(())
    }
    fn keep(&self) -> bool {
        self.quit
    }
}
fn incomplete<'a>(root: &Path, encoded: &'a mut Vec<u8>) -> Interrupted<'a> {
    let mut report = |_: &str, _, _, _| Ok(());
    Pump::new(&mut report)
        .send(encoded, Payload::Image(vec![62; 12 * 1024 * 1024]))
        .unwrap();
    let mut input = Interrupted {
        data: io::Cursor::new(&encoded[..9 * 1024 * 1024]),
        saved: Checkpoint::default(),
        quit: true,
    };
    assert!(Pump::new(&mut report).receive(&mut input, root).is_err());
    assert_eq!(input.saved.progress(), 66);
    input.data = io::Cursor::new(&encoded[..]);
    input.data.set_position(input.saved.cursor);
    input.quit = false;
    input
}

#[test]
fn resume_inside_a_numbered_maximum_length_directory() {
    let dir = tempdir().unwrap();
    let name = "图".repeat(80);
    let existing = dir.path().join(&name);
    fs::create_dir(&existing).unwrap();
    let mut bytes = vec![];
    let mut report = |_: &str, _, _, _| Ok(());
    let mut pump = Pump::new(&mut report);
    pump.send(&mut bytes, Payload::Paths(vec![existing]))
        .unwrap();
    let after_folder = 4 + u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let mut input = Interrupted {
        data: io::Cursor::new(&bytes[..after_folder]),
        saved: Checkpoint::default(),
        quit: true,
    };
    assert!(pump.receive(&mut input, dir.path()).is_err());
    input.data = io::Cursor::new(&bytes[..]);
    input.data.set_position(input.saved.cursor);
    let receipt = pump.receive(&mut input, dir.path()).unwrap();
    assert_eq!(receipt.first, format!("{name} (1)"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn altered_early_segment_is_never_published_after_restart() {
    let dir = tempdir().unwrap();
    let mut encoded = vec![];
    let mut input = incomplete(dir.path(), &mut encoded);
    let path = fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.write_all(b"tampered").unwrap();
    drop(f);
    let result = Pump::new(&mut |_, _, _, _| Ok(())).receive(&mut input, dir.path());
    assert!(result.err().unwrap().to_string().contains("断点数据已更改"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn cancelling_cold_receipt_discards_only_owned_partial() {
    let tmp = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let b = durable(tmp.path(), &kb, &ka);
    let inbox = &b.shared.inbox;
    fs::create_dir_all(inbox).unwrap();
    let mut encoded = vec![];
    let input = incomplete(inbox, &mut encoded);
    fs::write(inbox.join("Luma.png"), b"original").unwrap();
    let v = b.shared.vault.get().unwrap();
    let key = (ka.id(), [57; 16]);
    v.put(&key, Record::Open(Box::new(input.saved.clone())))
        .unwrap();
    let trust = b.shared.model.lock().unwrap().trust.clone();
    let restored = v.queue(&trust, inbox).unwrap();
    b.shared.model.lock().unwrap().suspended = restored.suspended;
    assert!(b.view().waiting);
    assert_eq!(b.view().progress, 66);
    b.cancel();
    assert!(v
        .put_active(
            &key,
            Record::Open(Box::new(input.saved)),
            &AtomicBool::new(true)
        )
        .is_err());
    assert!(matches!(
        v.get(&key).unwrap(),
        Some(Record::Closed(resume::FAILED))
    ));
    assert_eq!(fs::read_dir(inbox).unwrap().count(), 1);
    assert_eq!(fs::read(inbox.join("Luma.png")).unwrap(), b"original");
    assert!(v.queue(&trust, inbox).unwrap().suspended.is_empty());
}

#[test]
fn lost_file_receipt_survives_restart_and_does_not_create_a_copy() {
    let tmp = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let id = [21; 16];
    let port = listener();
    let addr = port.local_addr().unwrap();
    for first in [true, false] {
        let b = durable(tmp.path(), &kb, &ka);
        thread::scope(|pool| {
            let receiver = pool.spawn(|| b.shared.incoming(&kb, accept(&port)));
            let mut link = request(addr, &ka, b'R', id);
            if first {
                assert_eq!(response(&mut link), 0);
                Pump::new(&mut |_, _, _, _| Ok(()))
                    .send(&mut *link.wire, Payload::Image(vec![17; 65536]))
                    .unwrap();
            } else {
                assert_eq!(response(&mut link), resume::DONE);
            }
            receiver.join().unwrap().unwrap();
            drop(link);
        });
        assert_eq!(fs::read_dir(&b.shared.inbox).unwrap().count(), 1);
        let batch = b.poll(|_| false);
        assert_eq!(batch.arrivals.len(), usize::from(first));
        if first {
            assert!(
                matches!(&batch.arrivals[0], Arrival::Files {item: Some(name), ..} if name == "Luma.png")
            );
        }
        assert_eq!(batch.notice, if first { "已收到 · Luma.png" } else { "" });
    }
}

#[test]
fn many_small_files_and_zero_length_with_journal() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let (ka, kb) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let a = durable(left.path(), &ka, &kb);
    let b = durable(right.path(), &kb, &ka);
    let folder = left.path().join("batch");
    fs::create_dir_all(&folder).unwrap();
    let n = std::env::var("LUMA_TEST_FILES")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(48);
    for i in 0..n {
        fs::write(
            folder.join(format!("asset-{i}.dat")),
            vec![(i % 231) as u8; if i % 3 == 0 { 0 } else { 4096 }],
        )
        .unwrap();
    }
    let before = Instant::now();
    let sender = &*a.shared;
    let v = sender.vault.get().unwrap();
    let ticket = v
        .prepare(
            &kb.id(),
            Payload::Paths(vec![folder]),
            &AtomicBool::new(false),
        )
        .unwrap();
    let port = listener();
    let job = Job {
        id: kb.id(),
        peer: Endpoint {
            name: String::new(),
            service: String::new(),
            pair_ready: true,
            addrs: vec![port.local_addr().unwrap()],
        },
        body: None,
        bytes: 0,
        cancelled: a.shared.model.lock().unwrap().send_flag(&kb.id()),
    };
    thread::scope(|pool| {
        let receive = pool.spawn(|| b.shared.incoming(&kb, accept(&port)));
        sender
            .send_stream(&ka, &job, Some(&ticket), v.load(&ticket).unwrap())
            .unwrap();
        receive.join().unwrap().unwrap();
    });
    eprintln!(
        "batch {n} files in {:.2}s ({:.0}/s)",
        before.elapsed().as_secs_f64(),
        n as f64 / before.elapsed().as_secs_f64()
    );
    let batch = b.shared.inbox.join("batch");
    assert_eq!(b.poll_notice(|_| false), "已收到 · batch");
    assert_eq!(fs::read_dir(&batch).unwrap().count(), n);
    for i in 0..n {
        assert_eq!(
            fs::read(batch.join(format!("asset-{i}.dat"))).unwrap(),
            vec![(i % 231) as u8; if i % 3 == 0 { 0 } else { 4096 }]
        );
    }
}

#[test]
fn activated_job_does_not_start_over_on_a_reset_inbox() {
    let left = tempdir().unwrap();
    let right = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let a = durable(left.path(), &ka, &kb);
    let b = durable(right.path(), &kb, &ka);
    let v = a.shared.vault.get().unwrap();
    let t = v
        .prepare(
            &kb.id(),
            Payload::Image(vec![19; 32]),
            &AtomicBool::new(false),
        )
        .unwrap();
    v.activate(&t).unwrap();
    let trust = a.shared.model.lock().unwrap().trust.clone();
    let t = v
        .queue(&trust, &a.shared.inbox)
        .unwrap()
        .jobs
        .pop()
        .unwrap();
    assert!(t.active);
    let port = listener();
    let job = Job {
        id: kb.id(),
        peer: Endpoint {
            name: String::new(),
            service: String::new(),
            pair_ready: true,
            addrs: vec![port.local_addr().unwrap()],
        },
        body: None,
        bytes: 0,
        cancelled: a.shared.model.lock().unwrap().send_flag(&kb.id()),
    };
    thread::scope(|pool| {
        let remote = pool.spawn(|| b.shared.incoming(&kb, accept(&port)));
        let e = a
            .shared
            .send_stream(&ka, &job, Some(&t), v.load(&t).unwrap())
            .unwrap_err();
        assert!(e.to_string().contains("丢失断点"));
        remote.join().unwrap().unwrap();
    });
    assert!(!b.shared.inbox.exists());
}

#[test]
fn disable_removes_queued_and_unread_content_without_erasing_pairing() {
    let tmp = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(tmp.path(), &local, &peer);
    let v = hub.shared.vault.get().unwrap();
    let trust = hub.shared.model.lock().unwrap().trust.clone();
    let key = (peer.id(), [7; 16]);
    let t = v
        .prepare(
            &peer.id(),
            Payload::Text("pending".into()),
            &AtomicBool::new(false),
        )
        .unwrap();
    v.activate(&t).unwrap();
    v.put(&key, Record::Text("not copied".into())).unwrap();
    let saved = v.queue(&trust, &hub.shared.inbox).unwrap();
    assert_eq!(saved.texts.len(), 1);
    assert_eq!(saved.jobs.len(), 1);
    hub.disable();
    let fresh = Vault::new(tmp.path(), &local)
        .unwrap()
        .queue(&trust, &hub.shared.inbox)
        .unwrap();
    assert!(fresh.texts.is_empty() && fresh.jobs.is_empty());
    assert_eq!(hub.view().target, peer.id());
    assert!(matches!(
        v.get(&key).unwrap(),
        Some(Record::Closed(resume::DONE))
    ));
}

#[test]
fn interrupted_between_publish_and_checkpoint_creates_one_copy() {
    struct Crash<'a> {
        input: io::Cursor<&'a [u8]>,
        saved: Checkpoint,
        root: &'a Path,
    }
    impl Read for Crash<'_> {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.input.read(b)
        }
    }
    impl InboxStream for Crash<'_> {
        fn position(&self) -> u64 {
            self.input.position()
        }
        fn persist(&mut self, cp: &Checkpoint) -> io::Result<()> {
            if self.root.join("Luma (1).png").exists() {
                return Err(err("simulate process death"));
            }
            self.saved = cp.clone();
            Ok(())
        }
        fn keep(&self) -> bool {
            true
        }
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Luma.png"), "keep").unwrap();
    let mut payload = vec![];
    let mut report = |_: &str, _, _, _| Ok(());
    Pump::new(&mut report)
        .send(&mut payload, Payload::Image(vec![1; 3000]))
        .unwrap();
    let mut crash = Crash {
        input: io::Cursor::new(&payload[..]),
        saved: Checkpoint::default(),
        root,
    };
    assert!(Pump::new(&mut report).receive(&mut crash, root).is_err());
    assert!(root.join("Luma (1).png").is_file());
    let mut next = Interrupted {
        data: io::Cursor::new(&payload[..]),
        saved: crash.saved,
        quit: false,
    };
    next.data.set_position(next.saved.cursor);
    let receipt = Pump::new(&mut report).receive(&mut next, root).unwrap();
    assert_eq!(receipt.items, 1);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    assert_eq!(fs::read(root.join("Luma.png")).unwrap(), b"keep");
    assert_eq!(fs::read(root.join("Luma (1).png")).unwrap(), vec![1; 3000]);
}

#[test]
fn changed_source_on_disk_cannot_be_spliced_into_a_saved_job() {
    let tmp = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let a = durable(tmp.path(), &ka, &kb);
    let path = tmp.path().join("large.dat");
    fs::write(&path, vec![1; 5 * 1024 * 1024]).unwrap();
    let v = a.shared.vault.get().unwrap();
    let t = v
        .prepare(
            &kb.id(),
            Payload::Paths(vec![path.clone()]),
            &AtomicBool::new(false),
        )
        .unwrap();
    fs::write(&path, b"different file").unwrap();
    let plan = Vault::new(tmp.path(), &ka).unwrap().load(&t).unwrap();
    let mut bytes = vec![];
    let result = Pump::new(&mut |_, _, _, _| Ok(())).send_from(&mut bytes, &plan, 4 * 1024 * 1024);
    assert!(result.unwrap_err().to_string().contains("源文件已更改"));
    assert!(bytes.is_empty());
}

#[test]
fn changed_during_disconnect_and_then_quit_rejects_checkpoint() {
    let tmp = tempdir().unwrap();
    let ka = Identity::generate().unwrap();
    let kb = Identity::generate().unwrap();
    let b = durable(tmp.path(), &kb, &ka);
    let s = b.shared.clone();
    let port = listener();
    let addr = port.local_addr().unwrap();
    let id = [66; 16];
    thread::scope(|pool| {
        let receive = pool.spawn(|| s.incoming(&kb, accept(&port)));
        let mut link = request(addr, &ka, b'R', id);
        assert_eq!(response(&mut link), 0);
        write_frame(&mut *link.wire, br#"{"File":["unfinished.dat",1000000]}"#).unwrap();
        link.wire.write_all(&[14; 1024]).unwrap();
        link.wire.flush().unwrap();
        drop(link);
        wait_until("disconnected", || b.view().waiting);
        let path = fs::read_dir(&s.inbox)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&path, "unexpected change").unwrap();
        drop(b);
        assert!(receive.join().unwrap().is_err());
    });
    let v = Vault::new(tmp.path(), &kb).unwrap();
    assert!(matches!(
        v.get(&(ka.id(), id)).unwrap(),
        Some(Record::Closed(resume::FAILED))
    ));
    assert!(!s.inbox.join("unfinished.dat").exists());
}
