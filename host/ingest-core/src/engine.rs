//! Runs a live session: one thread per source, one writer thread that spools every
//! record to disk before applying it. Saving is therefore just copying the spool,
//! and nothing captured before "Save" was pressed is ever missing.

use crate::{
    Ns, Session, link,
    record::{self, LinkState, Record},
};
use bbench_protocol::*;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

enum Msg {
    Record(Record),
    /// Flush the spool, then acknowledge.
    Flush(Sender<io::Result<()>>),
}

struct Handle {
    stop: Arc<AtomicBool>,
    commands: Sender<Vec<u8>>,
}

pub struct Engine {
    pub session: Arc<RwLock<Session>>,
    t0: Instant,
    tx: Sender<Msg>,
    handles: Vec<Handle>,
    spool: PathBuf,
}

impl Engine {
    pub fn new() -> io::Result<Self> {
        let dir = std::env::temp_dir().join("baudbench");
        std::fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        // The clock alone is too coarse to tell two sessions of one process apart.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Relaxed);
        let spool = dir.join(format!("session-{}-{stamp}-{n}.bbench", std::process::id()));
        let mut file = record::Writer::create(&spool)?;
        let session = Arc::new(RwLock::new(Session::default()));
        let (tx, rx): (_, Receiver<Msg>) = unbounded();
        let shared = session.clone();
        std::thread::Builder::new().name("bbench-writer".into()).spawn(move || {
            let mut failed: Option<String> = None;
            while let Ok(first) = rx.recv() {
                let mut batch = vec![first];
                batch.extend(rx.try_iter().take(512));
                for m in &batch {
                    if let (Msg::Record(r), None) = (m, &failed) {
                        failed = file.write(r).err().map(|e| e.to_string());
                    }
                }
                {
                    let mut s = shared.write().unwrap();
                    batch.iter().for_each(|m| {
                        if let Msg::Record(r) = m {
                            s.apply(r)
                        }
                    });
                }
                for m in batch {
                    if let Msg::Flush(ack) = m {
                        let r = match &failed {
                            Some(e) => Err(io::Error::other(format!("the session spool stopped: {e}"))),
                            None => file.flush(),
                        };
                        let _ = ack.send(r);
                    }
                }
            }
        })?;
        Ok(Self { session, t0: Instant::now(), tx, handles: vec![], spool })
    }

    pub fn now(&self) -> Ns {
        self.t0.elapsed().as_nanos() as Ns
    }

    pub fn connect(&mut self, uri: &str) -> io::Result<usize> {
        link::Uri::parse(uri)?;
        let src = u8::try_from(self.handles.len()).map_err(|_| io::Error::other("too many sources in one session"))?;
        let _ = self.tx.send(Msg::Record(Record::Source { src, uri: uri.to_owned() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (commands, crx) = bounded(64);
        let w = Worker { src, uri: uri.to_owned(), t0: self.t0, tx: self.tx.clone(), stop: stop.clone(), commands: crx };
        std::thread::Builder::new().name(format!("bbench-src-{src}")).spawn(move || w.run())?;
        self.handles.push(Handle { stop, commands });
        Ok(src as usize)
    }

    pub fn disconnect(&self, source: usize) {
        if let Some(h) = self.handles.get(source) {
            h.stop.store(true, Relaxed);
        }
    }

    pub fn marker(&self, t_ns: Ns, text: String) {
        let _ = self.tx.send(Msg::Record(Record::Marker { t_ns, text }));
    }

    pub fn align(&self, source: usize, by_ns: Ns) {
        let _ = self.tx.send(Msg::Record(Record::Align { src: source as u8, by_ns }));
    }

    /// Move a source to a place in the list. `None` disconnects it and takes it off.
    pub fn arrange(&self, source: usize, at: Option<usize>) {
        if at.is_none() {
            self.disconnect(source);
        }
        let _ = self.tx.send(Msg::Record(Record::Arrange { src: source as u8, at: at.map(|a| a as u8) }));
    }

    fn command(&self, source: usize, ty: FrameType, channel: u8, payload: &[u8]) {
        let mut wire = [0; MAX_WIRE];
        if let (Some(h), Ok(n)) = (self.handles.get(source), encode_frame(FrameHeaderV1::new(ty, channel, 0, 0, 0), &[payload], &mut wire))
        {
            let _ = h.commands.try_send(wire[..n].to_vec());
        }
    }
    pub fn set_baud(&self, source: usize, channel: u8, baud: u32) {
        self.command(source, FrameType::UartConfig, channel, &baud.to_le_bytes());
    }
    pub fn write_uart(&self, source: usize, channel: u8, data: &[u8]) {
        data.chunks(MAX_PAYLOAD).for_each(|d| self.command(source, FrameType::UartWrite, channel, d));
    }

    /// Tell a probe on a cable which Wi-Fi network to join. Neither field is recorded.
    pub fn set_network(&self, source: usize, ssid: &str, password: &str) -> Result<(), &'static str> {
        let c = NetConfig { ssid, password };
        c.check()?;
        let mut buf = [0; NetConfig::MAX_LEN];
        let n = c.write(&mut buf).ok_or("these settings do not fit")?;
        self.command(source, FrameType::NetConfig, 0, &buf[..n]);
        Ok(())
    }

    /// Save everything since the session began. The extension picks the format.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let (ack, done) = bounded(1);
        self.tx.send(Msg::Flush(ack)).map_err(io::Error::other)?;
        done.recv().map_err(io::Error::other)??;
        if !record::is_jsonl(path) {
            return std::fs::copy(&self.spool, path).map(drop);
        }
        let mut w = record::Writer::create(path)?;
        for r in record::read(&self.spool)?.records {
            w.write(&r)?;
        }
        w.flush()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.handles.iter().for_each(|h| h.stop.store(true, Relaxed));
        let _ = std::fs::remove_file(&self.spool);
    }
}

struct Worker {
    src: u8,
    uri: String,
    t0: Instant,
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    commands: Receiver<Vec<u8>>,
}

impl Worker {
    fn now(&self) -> Ns {
        self.t0.elapsed().as_nanos() as Ns
    }
    fn state(&self, state: LinkState, detail: impl Into<String>) {
        let _ = self.tx.send(Msg::Record(Record::Link { src: self.src, rx_ns: self.now(), state, detail: detail.into() }));
    }

    fn run(self) {
        let mut backoff = Duration::from_millis(250);
        while !self.stop.load(Relaxed) {
            let started = Instant::now();
            match link::open(&self.uri, self.t0) {
                Ok(mut l) => {
                    self.state(LinkState::Up, "");
                    if let Err(e) = self.pump(&mut *l) {
                        self.state(LinkState::Down, e.to_string());
                    }
                }
                Err(e) => self.state(LinkState::Down, e.to_string()),
            }
            if started.elapsed() > Duration::from_secs(5) {
                backoff = Duration::from_millis(250);
            }
            let until = Instant::now() + backoff;
            while Instant::now() < until && !self.stop.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
            backoff = (backoff * 2).min(Duration::from_secs(4));
        }
        self.state(LinkState::Closed, "disconnected");
    }

    fn pump(&self, l: &mut dyn link::Link) -> io::Result<()> {
        let mut wire = [0; MAX_WIRE];
        let n = encode_frame(FrameHeaderV1::new(FrameType::HelloReq, 0, 0, 0, 0), &[], &mut wire).unwrap();
        l.send(&wire[..n])?;
        let (mut rx, mut buf) = (Deframer::new(), vec![0; 16 * 1024]);
        let (mut next_sync, mut syncs) = (self.now(), 0);
        while !self.stop.load(Relaxed) {
            for c in self.commands.try_iter() {
                l.send(&c)?;
            }
            let now = self.now();
            if now >= next_sync {
                let h = FrameHeaderV1::new(FrameType::SyncReq, 0, 0, 0, 0);
                let n = encode_frame(h, &[&(self.now() as u64).to_le_bytes()], &mut wire).unwrap();
                l.send(&wire[..n])?;
                // Converge quickly, then keep tracking.
                syncs += 1;
                next_sync = now + if syncs < 10 { 50_000_000 } else { 250_000_000 };
            }
            let n = l.recv(&mut buf)?;
            let rx_ns = self.now();
            let mut bad = 0;
            rx.feed(&buf[..n], |f| match f {
                Ok(f) => {
                    let mut raw = Vec::with_capacity(HEADER_LEN + f.payload.len());
                    raw.extend_from_slice(&f.header.to_bytes());
                    raw.extend_from_slice(f.payload);
                    let _ = self.tx.send(Msg::Record(Record::Frame { src: self.src, rx_ns, raw, note: None }));
                }
                Err(_) => bad += 1,
            });
            if bad > 0 {
                let _ = self.tx.send(Msg::Record(Record::BadFrames { src: self.src, rx_ns, count: bad }));
            }
        }
        Ok(())
    }
}
