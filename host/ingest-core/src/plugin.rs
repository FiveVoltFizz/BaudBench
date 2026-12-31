//! Sources that BaudBench does not know about. A plugin is a folder with a
//! `plugin.json` and whatever it starts; `docs/plugins.md` is the guide.
//!
//! Nothing of a plugin runs until someone connects to it or searches with it.

use crate::{
    lines::Lines,
    link::{Link, closed},
};
use bbench_protocol::plugin::{PLUGIN_ABI, PluginApi};
use serde::Deserialize;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const MANIFEST: &str = "plugin.json";
const API: u32 = 1;
/// Schemes a plugin cannot take over.
const RESERVED: &[&str] = &["serial", "uart", "tcp", "udp", "sim", "file", "http", "https"];

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Speaks {
    /// JSON, one object per line.
    #[default]
    Lines,
    /// The binary wire format.
    Frames,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Checked by `parse`.
    #[serde(rename = "api")]
    _api: u32,
    pub scheme: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// Program and arguments. The address is added at the end.
    #[serde(default)]
    run: Vec<String>,
    /// Instead of `run`: a shared library with the C interface.
    library: Option<String>,
    #[serde(default)]
    speaks: Speaks,
    /// Started with `--scan`, the program lists what is connected.
    #[serde(default)]
    pub scan: bool,
    pub target: Option<Target>,
    #[serde(default)]
    pub options: Vec<Opt>,
}
/// The part of the address after `://`.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub label: String,
    #[serde(default)]
    pub example: String,
    #[serde(default)]
    pub default: String,
}
/// One `key=value` of the address, shown as a field in the app.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Opt {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub help: String,
}

impl Manifest {
    pub fn parse(json: &str) -> Result<Self, String> {
        // Looked at first, so that a plugin for a later version says so instead of
        // failing on a field this one does not know.
        #[derive(Deserialize)]
        struct Version {
            api: Option<u32>,
        }
        let v: Version = serde_json::from_str(json).map_err(|e| e.to_string())?;
        match v.api {
            None => return Err(format!("\"api\": {API} is missing")),
            Some(API) => {}
            Some(n) => return Err(format!("needs plugin interface {n}, but this BaudBench has {API}")),
        }
        let m: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let ok = |s: &str| {
            s.starts_with(|c: char| c.is_ascii_lowercase()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if !ok(&m.scheme) {
            return Err(format!("scheme {:?} must be lowercase letters, digits and dashes", m.scheme));
        }
        if RESERVED.contains(&&*m.scheme) {
            return Err(format!("{}:// is built into BaudBench. Choose another scheme", m.scheme));
        }
        match (m.run.is_empty(), &m.library) {
            (true, None) => return Err("say what to start with \"run\", or name a \"library\"".into()),
            (false, Some(_)) => return Err("\"run\" and \"library\" exclude each other".into()),
            (true, Some(_)) if m.scan || m.speaks == Speaks::Lines => {
                return Err("a library needs \"speaks\": \"frames\" and cannot scan".into());
            }
            _ => {}
        }
        Ok(m)
    }

    /// The address for what was filled in. Fields left empty are left out, so the
    /// plugin's own defaults apply.
    pub fn uri<'a>(&self, target: &str, options: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
        let mut s = format!("{}://{}", self.scheme, target.trim());
        let mut sep = '?';
        for (k, v) in options.into_iter().filter(|o| !o.1.trim().is_empty()) {
            s.push(sep);
            s += &format!("{k}=");
            for c in v.trim().chars() {
                match c {
                    // Only what would end the value early or read as something else.
                    '%' | '&' | '#' | '+' => s += &format!("%{:02X}", c as u32),
                    c => s.push(c),
                }
            }
            sep = '&';
        }
        s
    }
}

#[derive(Clone, Debug)]
pub struct Plugin {
    pub manifest: Manifest,
    /// `None` for those that ship with BaudBench.
    pub dir: Option<PathBuf>,
}

/// A folder that looks like a plugin but is not usable.
#[derive(Clone, Debug)]
pub struct Problem {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub plugins: Vec<Plugin>,
    pub problems: Vec<Problem>,
}

/// Where a user's own plugins go.
pub fn user_folder() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    Some(if cfg!(windows) {
        var("APPDATA")?.join("BaudBench").join("plugins")
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support/BaudBench/plugins")
    } else {
        var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))?.join("baudbench/plugins")
    })
}

fn folders() -> Vec<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("plugins")));
    std::env::var_os("BBENCH_PLUGIN_DIR").map(PathBuf::from).into_iter().chain(user_folder()).chain(beside).collect()
}

/// Everything installed. Reads the folders each time, so a new plugin needs no restart.
pub fn installed() -> Found {
    installed_in(&folders())
}
fn installed_in(folders: &[PathBuf]) -> Found {
    let mut f = Found::default();
    for json in [
        include_str!("../../probe-sigrok-sidecar/fx2.json"),
        include_str!("../../probe-sigrok-sidecar/la1010.json"),
        include_str!("../../probe-sigrok-sidecar/plugin.json"),
        include_str!("../../probe-digilent-plugin/digital-discovery.json"),
        include_str!("../../probe-digilent-plugin/plugin.json"),
    ] {
        f.plugins.push(Plugin { manifest: Manifest::parse(json).expect("checked by a test"), dir: None });
    }
    for folder in folders {
        let mut dirs: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect();
        dirs.sort();
        // The folder may itself be a plugin, which is handy while writing one.
        dirs.insert(0, folder.clone());
        for dir in dirs {
            let path = dir.join(MANIFEST);
            let json = match std::fs::read_to_string(&path) {
                Ok(j) => j,
                Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => continue,
                Err(e) => {
                    f.problems.push(Problem { path, text: e.to_string() });
                    continue;
                }
            };
            match Manifest::parse(&json) {
                Err(text) => f.problems.push(Problem { path, text }),
                Ok(m) => match f.plugins.iter().find(|p| p.manifest.scheme == m.scheme) {
                    Some(p) if p.dir.as_ref() == Some(&dir) => {}
                    Some(p) => {
                        let text = format!("{}:// already belongs to {}, so this one is not used", m.scheme, p.manifest.name);
                        f.problems.push(Problem { path, text });
                    }
                    None => f.plugins.push(Plugin { manifest: m, dir: Some(dir) }),
                },
            }
        }
    }
    f
}

/// The link for an address whose scheme is not built in.
pub fn open(scheme: &str, uri: &str, t0: Instant) -> io::Result<Box<dyn Link>> {
    let f = installed();
    if let Some(p) = f.plugins.iter().find(|p| p.manifest.scheme == scheme) {
        return p.open(uri, t0);
    }
    let mut m = format!("no plugin for {scheme}:// is installed");
    if let Some(p) = f.problems.first() {
        m += &format!(". {} was skipped: {}", p.path.display(), p.text);
    }
    Err(io::Error::new(io::ErrorKind::NotFound, m))
}

/// Something `--scan` found.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Device {
    pub target: String,
    #[serde(default)]
    pub label: String,
}

impl Plugin {
    fn open(&self, uri: &str, t0: Instant) -> io::Result<Box<dyn Link>> {
        if let Some(stem) = &self.manifest.library {
            return Ok(Box::new(Library::load(&self.file(&libloading::library_filename(stem).to_string_lossy())?, uri)?));
        }
        let p = Process::spawn(&self.manifest.name, self.start(uri)?)?;
        Ok(match self.manifest.speaks {
            Speaks::Lines => Box::new(Lines::new(p, t0, false)),
            Speaks::Frames => Box::new(p),
        })
    }

    /// A file that belongs to the plugin.
    fn file(&self, name: &str) -> io::Result<PathBuf> {
        let Some(dir) = &self.dir else { return bundled(name) };
        let path = dir.join(name);
        if path.is_file() { Ok(path) } else { Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist", path.display()))) }
    }

    fn start(&self, arg: &str) -> io::Result<Child> {
        let run = &self.manifest.run;
        let exe = format!("{}{}", run[0], std::env::consts::EXE_SUFFIX);
        // Its own file first, then a program that is installed, such as python3.
        let own = self.file(&exe).or_else(|_| self.file(&run[0]));
        let program = match own {
            Ok(p) => p,
            Err(e) if self.dir.is_none() => return Err(e),
            Err(_) => PathBuf::from(&run[0]),
        };
        let go = |program: &Path| {
            let mut c = Command::new(program);
            c.args(&run[1..]).arg(arg).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            // Python would otherwise hold back its output until it has 8 kB.
            c.env("PYTHONUNBUFFERED", "1").env("PYTHONIOENCODING", "utf-8");
            if let Some(d) = &self.dir {
                c.current_dir(d);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000); // no console window
            }
            c.spawn()
        };
        let mut r = go(&program);
        if cfg!(windows) && run[0] == "python3" && r.is_err() {
            r = go(Path::new("py"));
        }
        r.map_err(|e| io::Error::new(e.kind(), format!("{} needs {}, which did not start: {e}", self.manifest.name, run[0])))
    }

    /// Ask the plugin what is connected. Takes as long as the plugin does, up to 10 s.
    pub fn scan(&self) -> io::Result<Vec<Device>> {
        if !self.manifest.scan {
            return Ok(vec![]);
        }
        let mut p = Process::spawn(&self.manifest.name, self.start("--scan")?)?;
        let (mut out, mut buf) = (vec![], [0; 4096]);
        let end = Instant::now() + Duration::from_secs(10);
        let stopped = loop {
            match p.recv(&mut buf) {
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) => break e,
            }
            if Instant::now() > end {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{} did not finish searching", self.manifest.name)));
            }
        };
        if !p.child.wait()?.success() {
            return Err(stopped);
        }
        let lines = out.split(|b| *b == b'\n').map(|l| l.trim_ascii()).filter(|l| !l.is_empty());
        lines
            .map(|l| {
                serde_json::from_slice(l).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} answered {:?}: {e}", self.manifest.name, String::from_utf8_lossy(l)),
                    )
                })
            })
            .collect()
    }
}

/// Helpers that ship with BaudBench: next to the executable, or in `BBENCH_PLUGIN_DIR`.
fn bundled(file: &str) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let mut dirs: Vec<PathBuf> = std::env::var_os("BBENCH_PLUGIN_DIR").map(PathBuf::from).into_iter().collect();
    dirs.extend(exe.ancestors().skip(1).take(2).map(PathBuf::from));
    dirs.iter().map(|d| d.join(file)).find(|p| p.is_file()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("{file} is not installed next to BaudBench or in BBENCH_PLUGIN_DIR"))
    })
}

/// A program on the other end of two pipes. A crash or a licence stays on its side.
struct Process {
    name: String,
    child: Child,
    /// `None` once it was told to stop.
    stdin: Option<crossbeam_channel::Sender<Vec<u8>>>,
    rx: crossbeam_channel::Receiver<Vec<u8>>,
    held: Vec<u8>,
    /// The last thing it printed as an error, which is usually the reason it stopped.
    said: Arc<Mutex<String>>,
    quiet: crossbeam_channel::Receiver<()>,
}
impl Process {
    fn spawn(name: &str, mut child: Child) -> io::Result<Self> {
        let (mut stdout, stderr, mut stdin) = (child.stdout.take().unwrap(), child.stderr.take().unwrap(), child.stdin.take().unwrap());
        let (tx, rx) = crossbeam_channel::bounded(1024);
        std::thread::spawn(move || {
            let mut buf = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = stdout.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        // On its own thread, because a plugin that never reads would block us.
        let (stdin_tx, commands) = crossbeam_channel::bounded::<Vec<u8>>(256);
        std::thread::spawn(move || {
            for c in commands {
                if stdin.write_all(&c).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let said = Arc::new(Mutex::new(String::new()));
        let (done, quiet) = crossbeam_channel::bounded(0);
        let (last, who) = (said.clone(), name.to_owned());
        std::thread::spawn(move || {
            let _done = done; // dropped at the end, which wakes `quiet`
            let mut r = BufReader::new(stderr);
            let mut line = vec![];
            while let Ok(1..) = r.read_until(b'\n', &mut line) {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                line.clear();
                if !text.trim().is_empty() {
                    eprintln!("{who}: {text}");
                    *last.lock().unwrap() = text.trim().chars().take(300).collect();
                }
            }
        });
        Ok(Self { name: name.to_owned(), child, stdin: Some(stdin_tx), rx, held: vec![], said, quiet })
    }
}
impl Link for Process {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.held.is_empty() {
            match self.rx.recv_timeout(crate::link::POLL) {
                Ok(b) => self.held = b,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Ok(0),
                Err(_) => {
                    // Its last words may still be on the way.
                    let _ = self.quiet.recv_timeout(Duration::from_millis(500));
                    let said = self.said.lock().unwrap().clone();
                    let why = match (said.is_empty(), self.child.try_wait()?) {
                        (false, _) => said,
                        (true, Some(status)) => format!("{status}, without saying why"),
                        (true, None) => "it closed its output".into(),
                    };
                    return Err(io::Error::other(format!("{} stopped: {why}", self.name)));
                }
            }
        }
        let n = self.held.len().min(buf.len());
        buf[..n].copy_from_slice(&self.held[..n]);
        self.held.drain(..n);
        Ok(n)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        // If it is gone, `recv` says why.
        if let Some(s) = &self.stdin {
            let _ = s.try_send(b.to_vec());
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        // End of input asks it to release the hardware; insist after a moment.
        self.stdin = None;
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Library {
    api: &'static PluginApi,
    handle: *mut c_void,
}
// SAFETY: the ABI requires handles to be usable from any one thread at a time.
unsafe impl Send for Library {}

impl Library {
    fn load(path: &Path, uri: &str) -> io::Result<Self> {
        // SAFETY: only files from our own install or a plugin the user installed are loaded.
        // The library is leaked, so the returned table lives for the rest of the process.
        let api = unsafe {
            let lib = Box::leak(Box::new(libloading::Library::new(path).map_err(io::Error::other)?));
            let f: libloading::Symbol<unsafe extern "C" fn() -> *const PluginApi> =
                lib.get(b"bbench_plugin_v1").map_err(io::Error::other)?;
            f().as_ref().filter(|a| a.abi == PLUGIN_ABI)
        }
        .ok_or_else(|| io::Error::other(format!("{} was built for another BaudBench version", path.display())))?;
        let curi = CString::new(uri)?;
        let mut err = [0 as c_char; 256];
        // SAFETY: arguments follow the contract documented on `PluginApi`.
        let handle = unsafe { (api.open)(curi.as_ptr(), err.as_mut_ptr(), err.len()) };
        if handle.is_null() {
            err[255] = 0;
            // SAFETY: the buffer is terminated above.
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            return Err(io::Error::other(msg));
        }
        Ok(Self { api, handle })
    }
}
impl Link for Library {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the handle is live until drop; the buffer is ours.
        usize::try_from(unsafe { (self.api.read)(self.handle, buf.as_mut_ptr(), buf.len()) }).map_err(|_| closed())
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        // SAFETY: as above.
        let n = unsafe { (self.api.write)(self.handle, b.as_ptr(), b.len()) };
        if n < 0 { Err(closed()) } else { Ok(()) }
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: called exactly once.
        unsafe { (self.api.close)(self.handle) }
    }
}

/// Write a working plugin into the user's plugin folder, or into `name` if that is a path.
pub fn create(name: &str) -> io::Result<PathBuf> {
    let invalid = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    let dir = if name.contains(['/', '\\']) {
        PathBuf::from(name)
    } else {
        user_folder().ok_or_else(|| invalid("there is no home folder; give a path instead".into()))?.join(name)
    };
    let scheme = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let json = include_str!("../../../plugins/template/plugin.json").replace("\"template\"", &format!("{scheme:?}"));
    let m = Manifest::parse(&json).map_err(invalid)?;
    if let Some(p) = installed().plugins.iter().find(|p| p.manifest.scheme == m.scheme) {
        return Err(invalid(format!("{}:// already belongs to {}", m.scheme, p.manifest.name)));
    }
    std::fs::create_dir_all(&dir)?;
    for (file, text) in [(MANIFEST, json.as_str()), ("probe.py", include_str!("../../../plugins/template/probe.py"))] {
        std::fs::File::create_new(dir.join(file))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.join(file).display())))?
            .write_all(text.as_bytes())?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_are_checked() {
        let ok = r#"{"api":1,"scheme":"psu","name":"Bench supply","run":["python3","psu.py"],"options":[{"key":"rate","label":"Rate"}]}"#;
        let m = Manifest::parse(ok).unwrap();
        assert_eq!(m.speaks, Speaks::Lines);
        for (from, to, want) in [
            ("\"api\":1,", "", "\"api\": 1 is missing"),
            ("\"api\":1", "\"api\":2,\"new_field\":0", "needs plugin interface 2"),
            ("\"psu\"", "\"serial\"", "built into"),
            ("\"psu\"", "\"My PSU\"", "lowercase"),
            ("\"run\"", "\"rum\"", "unknown field `rum`"),
            ("\"run\":[\"python3\",\"psu.py\"],", "", "say what to start"),
            ("\"run\":[\"python3\",\"psu.py\"]", "\"library\":\"psu\"", "frames"),
        ] {
            let e = Manifest::parse(&ok.replace(from, to)).unwrap_err();
            assert!(e.contains(want), "{to}: {e}");
        }
    }

    #[test]
    fn addresses_hold_what_was_typed() {
        let m = &installed_in(&[]).plugins[2].manifest;
        assert_eq!(
            m.uri(" fx2lafw ", [("rate", "1000000"), ("channels", "D0=SCL,D1=R&D")]),
            "sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=R%26D"
        );
        assert_eq!(m.uri("", [("rate", " ")]), "sigrok://");
    }

    #[test]
    fn folders_are_searched_and_broken_ones_reported() {
        let root = std::env::temp_dir().join(format!("bbench-plugins-{}", std::process::id()));
        let put = |dir: &str, json: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(MANIFEST), json).unwrap();
        };
        let json = |scheme: &str| format!(r#"{{"api":1,"scheme":"{scheme}","name":"N","run":["x"]}}"#);
        put("a", &json("one"));
        put("b", &json("sigrok"));
        put("c", "{");
        std::fs::create_dir_all(root.join("not-a-plugin")).unwrap();
        std::fs::write(root.join("readme.txt"), "").unwrap();
        let f = installed_in(&[root.clone(), root.join("a")]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            f.plugins.iter().map(|p| p.manifest.scheme.as_str()).collect::<Vec<_>>(),
            ["fx2", "la1010", "sigrok", "digital-discovery", "digilent", "one"]
        );
        assert_eq!(f.problems.len(), 2, "{:?}", f.problems);
        assert!(f.problems[0].text.contains("already belongs"));
    }
}
