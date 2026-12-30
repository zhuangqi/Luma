use super::persistence::{durable, wait_until};
use super::*;

#[test]
fn forgetting_one_peer_preserves_other_transfers_and_unread_texts() {
    let tmp = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let a = Identity::generate().unwrap().id();
    let other = Identity::generate().unwrap();
    let b = other.id();
    let hub = durable(tmp.path(), &local, &other);
    let s = &hub.shared;
    s.edit(|t| {
        t.known.insert(a.clone(), "old".into());
        Ok(())
    })
    .unwrap();
    let trust = s.model.lock().unwrap().trust.clone();
    let v = s.vault.get().unwrap();
    for (peer, text) in [(&b, "keep"), (&a, "forget")] {
        let ticket = v
            .prepare(peer, Payload::Text(text.into()), &AtomicBool::new(false))
            .unwrap();
        v.activate(&ticket).unwrap();
        v.put(&(peer.clone(), [1; 16]), Record::Text(text.into()))
            .unwrap();
        v.put(&(peer.clone(), [2; 16]), Record::Open(Box::default()))
            .unwrap();
    }
    let saved = v.queue(&trust, &s.inbox).unwrap();
    {
        let mut m = s.model.lock().unwrap();
        m.texts = saved.texts;
        m.suspended = saved.suspended;
        m.auto_copy_from = Some(((a.clone(), [1; 16]), "old".into()));
    }
    hub.select(&a, true).unwrap();
    assert_eq!(hub.view().target, b);
    assert_eq!(hub.view().texts, 1);
    assert_eq!(hub.text().as_deref(), Some("keep"));
    hub.poll_notice(|_| panic!("forgetting a device cannot promote an older clipboard item"));
    assert!(hub.view().waiting);
    // Even after a future re-pair, revoked work must not reappear.
    let saved = Vault::new(tmp.path(), &local)
        .unwrap()
        .queue(&trust, &s.inbox)
        .unwrap();
    assert_eq!(saved.jobs.len(), 1);
    assert_eq!(saved.jobs[0].pin, b);
    assert_eq!(saved.suspended.len(), 1);
    assert_eq!(saved.suspended[0].0, (b, [2; 16]));
    assert_eq!(saved.texts.len(), 1);
    assert_eq!(saved.texts[0].1, "keep");
}

#[test]
fn revocation_reports_an_unreadable_record_and_still_clears_valid_jobs() {
    let tmp = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(tmp.path(), &local, &peer);
    let vault = hub.shared.vault.get().unwrap();
    let trust = hub.shared.model.lock().unwrap().trust.clone();
    let bad = tmp
        .path()
        .join("Resume-v1")
        .join(format!("in-{}-{:032x}", peer.id(), 1));
    fs::write(&bad, b"truncated").unwrap();
    vault
        .prepare(
            &peer.id(),
            Payload::Text("queued".into()),
            &AtomicBool::new(false),
        )
        .unwrap();
    let key = (peer.id(), [2; 16]);
    vault.put(&key, Record::Text("unread".into())).unwrap();
    assert!(hub.select(&peer.id(), true).is_err());
    assert!(hub.view().target.is_empty());
    assert!(matches!(
        vault.get(&key),
        Ok(Some(Record::Closed(resume::DONE)))
    ));
    assert!(vault
        .queue(&trust, &hub.shared.inbox)
        .unwrap()
        .jobs
        .is_empty());
    assert_eq!(fs::read(bad).unwrap(), b"truncated");
}

#[test]
fn revocation_cancels_only_the_selected_peers_jobs_in_both_lanes() {
    let tmp = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let mut hub = durable(tmp.path(), &local, &a);
    let (files, rx) = mpsc::sync_channel(4);
    let (texts, text_rx) = mpsc::sync_channel(4);
    hub.tx = files;
    hub.text_tx = texts;
    for peer in [&a, &b] {
        let mut m = hub.shared.model.lock().unwrap();
        m.trust.known.insert(peer.id(), "PC".into());
        m.peers.insert(
            peer.id(),
            Endpoint {
                name: "PC".into(),
                addrs: vec![],
                service: String::new(),
                pair_ready: true,
            },
        );
        drop(m);
        hub.select(&peer.id(), false).unwrap();
        hub.send(Payload::Image(vec![1])).unwrap();
        hub.send(Payload::Text("text".into())).unwrap();
    }
    assert_eq!(hub.view().pending, 4);
    hub.select(&a.id(), true).unwrap();
    assert_eq!(hub.view().pending, 2);
    let vault = hub.shared.vault.get().unwrap();
    for lane in [rx, text_rx] {
        let first = lane.recv().unwrap();
        let second = lane.recv().unwrap();
        assert!(first.cancelled.load(SeqCst));
        assert!(!second.cancelled.load(SeqCst));
        assert!(vault
            .prepare(&first.id, first.body.unwrap(), &first.cancelled)
            .is_err());
        vault
            .prepare(&second.id, second.body.unwrap(), &second.cancelled)
            .unwrap();
    }
    // This fixture owns the preparation queues in place of the workers.
    hub.shared.model.lock().unwrap().preparing = 0;
    hub.cancel();
    assert_eq!(hub.view().pending, 0);
    assert!(!hub.view().waiting);
}

#[test]
fn stale_cancel_does_not_discard_a_reception_behind_live_progress() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &peer);
    let key = (peer.id(), [1; 16]);
    let vault = hub.shared.vault.get().unwrap();
    vault.put(&key, Record::Open(Box::default())).unwrap();
    hub.shared
        .model
        .lock()
        .unwrap()
        .suspended
        .push((key.clone(), 20));
    let paused = hub.view();
    assert!(paused.waiting);

    // Another reception starts reporting progress before the UI handles the click.
    hub.shared.model.lock().unwrap().progress = 70;
    assert!(!hub.view().waiting);
    hub.cancel_at(paused.cancel_token);
    assert!(matches!(vault.get(&key), Ok(Some(Record::Open(_)))));
    hub.shared.message("已接收".into(), Notice::Status);
    assert!(hub.view().waiting);
    hub.cancel_at(hub.view().cancel_token);
    assert!(!hub.view().waiting);
}

#[test]
fn paused_receptions_remain_independently_cancellable() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &a);
    let s = &hub.shared;
    s.edit(|t| {
        t.known.insert(b.id(), "other".into());
        Ok(())
    })
    .unwrap();
    let port = listener();
    let addr = port.local_addr().unwrap();
    thread::scope(|pool| {
        let pause = |peer: &Identity, count: usize| {
            let reader = pool.spawn(|| s.incoming(&local, accept(&port)));
            let mut link = request(addr, peer, b'R', [3; 16]);
            assert_eq!(response(&mut link), 0);
            write_frame(&mut *link.wire, br#"{"File":["unfinished.png",1000000]}"#).unwrap();
            link.wire.write_all(&[1; 4096]).unwrap();
            link.wire.flush().unwrap();
            wait_until("first file progress", || {
                let view = hub.view();
                !view.waiting && view.status.contains("unfinished.png") && view.progress == 0
            });
            // An unrelated status change must not replace this connection's
            // last progress sample when the socket subsequently goes away.
            hub.select(&peer.id(), false).unwrap();
            drop(link);
            wait_until("paused file", || {
                s.model.lock().unwrap().suspended.len() == count
            });
            reader
        };
        let first = pause(&a, 1);
        let first_button = hub.view().cancel_token;
        let second = pause(&b, 2);
        hub.cancel_at(first_button);
        assert_eq!(s.model.lock().unwrap().suspended.len(), 2);
        hub.select(&a.id(), true).unwrap();
        assert!(first.join().unwrap().is_err());
        assert!(!second.is_finished());
        assert_eq!(fs::read_dir(&s.inbox).unwrap().count(), 1);
        assert!(hub.view().waiting && hub.view().status.contains("other"));
        let progress = hub.view().progress;
        hub.cancel_at(hub.view().cancel_token);
        assert!(second.join().unwrap().is_err());
        assert_eq!(progress, 0);
        assert!(!hub.view().waiting);
        assert_eq!(fs::read_dir(&s.inbox).unwrap().count(), 0);
    });
}

#[test]
fn failed_final_receipt_does_not_announce_success() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &peer);
    let port = listener();
    let addr = port.local_addr().unwrap();
    let mut bytes = vec![];
    Pump::new(&mut |_, _, _, _| Ok(()))
        .send(&mut bytes, Payload::Image(vec![1; 32]))
        .unwrap();
    thread::scope(|pool| {
        let receiver = pool.spawn(|| hub.shared.incoming(&local, accept(&port)));
        let mut link = request(addr, &peer, b'R', [8; 16]);
        assert_eq!(response(&mut link), 0);
        // Withhold the final frame until the last file checkpoint is on disk.
        let split = bytes.len() - 4 - br#""Done""#.len();
        link.wire.write_all(&bytes[..split]).unwrap();
        link.wire.flush().unwrap();
        let vault = hub.shared.vault.get().unwrap();
        let key = (peer.id(), [8; 16]);
        wait_until("published checkpoint", || {
            assert!(
                !receiver.is_finished(),
                "receiver stopped before publication: {}",
                hub.view().status
            );
            matches!(vault.get(&key).unwrap(), Some(Record::Open(cp))
                if cp.cursor == split as u64 && cp.progress() < 0)
        });
        fs::rename(dir.path().join("Resume-v1"), dir.path().join("unavailable")).unwrap();
        link.wire.write_all(&bytes[split..]).unwrap();
        link.wire.flush().unwrap();
        let error = receiver.join().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    });
    assert_eq!(
        fs::read(hub.shared.inbox.join("Luma.png")).unwrap(),
        [1; 32]
    );
    let state = hub.poll(|_| false);
    assert!(state.notice.contains("接收中断"));
    assert!(state.arrivals.is_empty());
}

#[test]
fn failure_to_commit_a_copy_keeps_the_text_for_manual_retry() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &peer);
    let key = (peer.id(), [9; 16]);
    let vault = hub.shared.vault.get().unwrap();
    vault.put(&key, Record::Text("retry".into())).unwrap();
    {
        let mut m = hub.shared.model.lock().unwrap();
        m.texts.push_back((key.clone(), "retry".into()));
        m.auto_copy_from = Some((key.clone(), "remote".into()));
    }
    let records = dir.path().join("Resume-v1");
    let unavailable = dir.path().join("unavailable");
    fs::rename(&records, &unavailable).unwrap();
    assert!(hub.poll_notice(|_| true).contains("未能清除"));
    assert_eq!(hub.text().as_deref(), Some("retry"));
    fs::rename(&unavailable, &records).unwrap();
    hub.poll_notice(|_| panic!("no automatic clipboard retry"));
    hub.copied();
    assert!(hub.text().is_none());
    assert!(matches!(
        vault.get(&key),
        Ok(Some(Record::Closed(resume::DONE)))
    ));
}

#[test]
fn mixed_bursts_keep_counts_and_only_copy_the_latest_live_text_once() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &peer);
    let s = &hub.shared;
    {
        let mut m = s.model.lock().unwrap();
        for (i, text) in ["first", "second", "third"].into_iter().enumerate() {
            let key = (peer.id(), [i as u8; 16]);
            m.texts.push_back((key.clone(), text.into()));
            m.auto_copy_from = Some((key, "Mac".into()));
        }
    }
    for _ in 0..1000 {
        s.message("file".into(), Notice::Received(None));
    }
    s.message("sent".into(), Notice::Sent);
    assert!(!hub.view().auto_hide);
    let state = hub.poll(|text| {
        assert_eq!(text, "third");
        // A wake while the clipboard is busy belongs to the next poll.
        s.message("file B".into(), Notice::Received(None));
        true
    });
    assert_eq!(state.texts, 2);
    assert!(state.notice.contains("可直接粘贴"));
    assert!(state.notice.contains("1000 批文件"));
    assert!(state.notice.contains("已送达 1 个任务"));
    assert!(!state.notice.contains("third"));
    assert_eq!(state.feedback, "sent");
    assert!(matches!(
        state.arrivals.as_slice(),
        [Arrival::Files { item: None, .. }, Arrival::Text { .. }]
    ));
    assert!(!serde_json::to_string(&state.arrivals)
        .unwrap()
        .contains("third"));
    assert!(!state.auto_hide);
    assert_eq!(hub.poll(|_| panic!()).notice, "file B");
    assert!(hub.poll(|_| panic!()).notice.is_empty());
    assert_eq!(hub.text().as_deref(), Some("first"));
    hub.copied();
    assert_eq!(hub.text().as_deref(), Some("second"));
    s.message("已送达".into(), Notice::Message);
    assert!(!hub.poll(|_| panic!()).auto_hide);
    s.message("delivered".into(), Notice::Sent);
    let sent = hub.poll(|_| panic!());
    assert!(sent.auto_hide);
    assert!(serde_json::to_value(sent).unwrap()["autoHide"]
        .as_bool()
        .unwrap());
    assert!(!hub.poll(|_| panic!()).auto_hide);
}

#[test]
fn bitmap_cancel_during_conversion_never_publishes_a_job() {
    let dir = tempdir().unwrap();
    let local = Identity::generate().unwrap();
    let peer = Identity::generate().unwrap();
    let hub = durable(dir.path(), &local, &peer);
    let vault = hub.shared.vault.get().unwrap();
    let flag = hub.shared.model.lock().unwrap().send_flag(&peer.id());
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let conversion = barrier.clone();
    let bitmap = Payload::bitmap(vec![123], move |bytes| {
        assert_eq!(bytes, &[123]);
        conversion.wait();
        conversion.wait();
        Ok(vec![1; 100])
    });
    thread::scope(|s| {
        let worker = s.spawn(|| vault.prepare(&peer.id(), bitmap, &flag));
        barrier.wait();
        hub.cancel();
        barrier.wait();
        assert!(worker.join().unwrap().is_err());
    });
    assert_eq!(hub.view().pending, 0);
    let trust = hub.shared.model.lock().unwrap().trust.clone();
    assert!(vault
        .queue(&trust, &hub.shared.inbox)
        .unwrap()
        .jobs
        .is_empty());
    let skipped = Payload::bitmap(vec![1], |_| panic!("cancelled before conversion"));
    assert!(vault.prepare(&peer.id(), skipped, &flag).is_err());
}

#[test]
fn notification_targets_survive_interleaved_status_changes() {
    let dir = tempdir().unwrap();
    let hub = durable(
        dir.path(),
        &Identity::generate().unwrap(),
        &Identity::generate().unwrap(),
    );
    for item in ["A (1).png", "B & C"] {
        hub.shared
            .message(item.into(), Notice::Received(Some(item.into())));
    }
    hub.shared.message("已配对".into(), Notice::Message);
    assert!(hub.view().arrivals.is_empty());
    let batch = hub.poll(|_| panic!());
    assert_eq!(batch.feedback, "已配对");
    let json = serde_json::to_value(batch.arrivals).unwrap();
    assert_eq!(json[0]["kind"], "files");
    assert_eq!(json[0]["item"], "A (1).png");
    assert_eq!(json[1]["item"], "B & C");
    assert!(hub.poll(|_| panic!()).arrivals.is_empty());
}
