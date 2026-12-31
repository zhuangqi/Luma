use super::*;
use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent, ServiceInfo};

const SERVICE: &str = "_lumadrop._tcp.local.";
// mdns-sd queries at 0, 1, 3, 7, ... seconds, eventually an hour apart.
// Keep listening between queries, but bound that backoff for late arrivals.
const ACTIVE: Duration = Duration::from_secs(8);
const IDLE: Duration = Duration::from_secs(60);
const MIN_INTERVAL: Duration = Duration::from_secs(2);
const GRACE: Duration = Duration::from_secs(12);

pub(super) struct Discovery {
    mdns: ServiceDaemon,
    fullname: String,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.mdns.unregister(&self.fullname);
        let _ = self.mdns.shutdown();
    }
}

impl Discovery {
    pub(super) fn new(
        id: &str,
        name: &str,
        port: u16,
    ) -> io::Result<(Self, Receiver<ServiceEvent>)> {
        let short = &id[..16];
        let service = ServiceInfo::new(
            SERVICE,
            short,
            &format!("luma-{short}.local."),
            "",
            port,
            &[("id", id), ("name", name), ("pair", "2")][..],
        )
        .map_err(io::Error::other)?
        .enable_addr_auto();
        let discovery = Self {
            mdns: ServiceDaemon::new().map_err(io::Error::other)?,
            fullname: service.get_fullname().to_owned(),
        };
        let mdns = &discovery.mdns;
        if cfg!(test) {
            mdns.disable_interface(mdns_sd::IfKind::All)
                .map_err(io::Error::other)?;
            mdns.enable_interface(mdns_sd::IfKind::LoopbackV4)
                .map_err(io::Error::other)?;
        } else {
            mdns.disable_interface(vec![mdns_sd::IfKind::IPv6, mdns_sd::IfKind::LoopbackV4])
                .map_err(io::Error::other)?;
        }
        let events = mdns.browse(SERVICE).map_err(io::Error::other)?;
        mdns.register(service).map_err(io::Error::other)?;
        Ok((discovery, events))
    }

    pub(super) fn watch(
        &self,
        shared: &Arc<Shared>,
        id: String,
        mut events: Receiver<ServiceEvent>,
    ) {
        let (tx, wake) = flume::bounded(1);
        shared.model.lock().unwrap().discovery_wake = Some(tx);
        let mdns = self.mdns.clone();
        let s = shared.clone();
        thread::spawn(move || {
            let mut missing = HashMap::new();
            let mut started = Instant::now();
            let mut deadline = started + s.model.lock().unwrap().browse_interval();
            while !s.stop.load(SeqCst) {
                if Instant::now() < deadline {
                    let result = flume::Selector::new()
                        .recv(&wake, |_| None)
                        .recv(&events, Some)
                        .wait_deadline(deadline);
                    match result {
                        Ok(Some(Ok(event))) => {
                            s.discovery_event(&id, event, &mut missing);
                            continue;
                        }
                        Ok(Some(Err(_))) => break,
                        Ok(None) if started.elapsed() < MIN_INTERVAL => {
                            // The first probes are still in flight. An early open
                            // must still shorten a previously idle deadline.
                            deadline = deadline.min(started + ACTIVE);
                            continue;
                        }
                        _ => {}
                    }
                }
                // stop_browse cancels the old retries and clears known answers.
                // Drain through SearchStopped so a queued goodbye isn't lost.
                if mdns.stop_browse(SERVICE).is_err() {
                    deadline = Instant::now() + MIN_INTERVAL;
                    continue;
                }
                while let Ok(event) = events.recv() {
                    if matches!(event, ServiceEvent::SearchStopped(_)) {
                        break;
                    }
                    s.discovery_event(&id, event, &mut missing);
                }
                events = loop {
                    if s.stop.load(SeqCst) {
                        return;
                    }
                    match mdns.browse(SERVICE) {
                        Ok(rx) => break rx,
                        Err(mdns_sd::Error::Again) => thread::sleep(Duration::from_millis(100)),
                        Err(_) => return,
                    }
                };
                started = Instant::now();
                let mut m = s.model.lock().unwrap();
                deadline = started + m.browse_interval();
                if m.begin_browse(&mut missing, started) {
                    drop(m);
                    s.peers_changed();
                }
            }
        });
    }
}

impl Model {
    pub(super) fn wake_discovery(&self) {
        if let Some(tx) = &self.discovery_wake {
            let _ = tx.try_send(());
        }
    }

    fn browse_interval(&self) -> Duration {
        if self.open || self.waiting || !self.suspended.is_empty() || self.pending() > 0 {
            ACTIVE
        } else {
            IDLE
        }
    }

    // A fresh browse clears the daemon's cache, not the panel's address book.
    // Allow several unanswered probes before aging out a silent peer.
    fn begin_browse(&mut self, missing: &mut HashMap<String, Instant>, now: Instant) -> bool {
        let before = self.peers.len();
        self.peers.retain(|id, _| {
            let since = missing.entry(id.clone()).or_insert(now);
            now.duration_since(*since) < GRACE
        });
        missing.retain(|id, _| self.peers.contains_key(id));
        before != self.peers.len()
    }
}

impl Shared {
    fn peers_changed(&self) {
        self.changed.notify_all();
        (self.notify)();
    }

    fn discovery_event(
        &self,
        local: &str,
        event: ServiceEvent,
        missing: &mut HashMap<String, Instant>,
    ) {
        if self.stop.load(SeqCst) {
            return;
        }
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let Some(key) = info.get_property_val_str("id") else {
                    return;
                };
                if key == local || key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return;
                }
                let mut addrs: Vec<_> = info
                    .get_addresses_v4()
                    .into_iter()
                    .filter(|a| lan(*a))
                    .map(|a| SocketAddr::from((a, info.get_port())))
                    .collect();
                if addrs.is_empty() {
                    return;
                }
                // The resolver returns a HashSet. Order alone must not wake senders.
                addrs.sort_unstable();
                let peer = Endpoint {
                    name: clean(info.get_property_val_str("name").unwrap_or("Luma")),
                    addrs,
                    service: info.get_fullname().into(),
                    pair_ready: info.get_property_val_str("pair") == Some("2"),
                };
                let mut m = self.model.lock().unwrap();
                missing.remove(key);
                if m.peers.get(key) == Some(&peer)
                    || (!m.peers.contains_key(key) && m.peers.len() >= 128)
                {
                    return;
                }
                m.peers.insert(key.to_owned(), peer);
                if m.status == "等待附近设备…" {
                    m.status = "局域网加密直传".into()
                }
            }
            ServiceEvent::ServiceRemoved(_, name) => {
                let mut m = self.model.lock().unwrap();
                let before = m.peers.len();
                m.peers.retain(|_, p| p.service != name);
                if before == m.peers.len() {
                    return;
                }
                missing.retain(|id, _| m.peers.contains_key(id));
            }
            _ => return,
        }
        self.peers_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_and_resuming_reach_later_addresses_without_reordering_discovery() {
        let peer = Endpoint {
            name: "Mac".into(),
            addrs: (1..=13).map(|i| ([127, 0, 0, i], 1234).into()).collect(),
            service: "mac.local.".into(),
            pair_ready: true,
        };
        let mut m = Model::default();
        let mut resume = 0;
        for batch in peer.addrs.chunks(6) {
            m.peers.insert("mac".into(), peer.clone());
            assert_eq!(m.pairing_addresses("mac", &peer), batch);
            assert_eq!(m.peers["mac"].address_batch(&mut resume), batch);
            assert!(m.peers["mac"] == peer);
        }
        assert_eq!(m.pairing_addresses("mac", &peer), &peer.addrs[..6]);
        let mut changed = peer.clone();
        changed.addrs.truncate(1);
        assert_eq!(changed.address_batch(&mut resume), &peer.addrs[..1]);
        assert_eq!(m.pairing_addresses("mac", &changed), &peer.addrs[..1]);
        changed.addrs.clear();
        assert!(changed.address_batch(&mut resume).is_empty());
    }

    #[test]
    fn lost_replies_have_a_grace_period_and_do_not_change_trust() {
        let mut m = Model::default();
        let now = Instant::now();
        let mut missing = HashMap::new();
        m.trust.target = "mac".into();
        m.trust.known.insert("mac".into(), "Mac".into());
        m.peers.insert(
            "mac".into(),
            Endpoint {
                name: "Mac".into(),
                addrs: vec![([127, 0, 0, 1], 1234).into()],
                service: "mac.local.".into(),
                pair_ready: true,
            },
        );
        assert_eq!(m.browse_interval(), IDLE);
        m.open = true;
        assert_eq!(m.browse_interval(), ACTIVE);
        assert!(!m.begin_browse(&mut missing, now));
        assert!(!m.begin_browse(&mut missing, now + ACTIVE));
        assert!(m.begin_browse(&mut missing, now + ACTIVE * 2));
        assert!(m.peers.is_empty() && missing.is_empty());
        assert_eq!(m.trust.known[&m.trust.target], "Mac");
    }
}
