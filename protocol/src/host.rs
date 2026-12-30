//! What sources that run on a computer have in common: reading their address, and
//! finding edges in the samples of a logic analyzer.

/// `scheme://target?key=value&…`, with `%26` and the like undone.
#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub scheme: String,
    pub target: String,
    pub options: Vec<(String, String)>,
}
impl Address {
    pub fn parse(uri: &str) -> Result<Self, String> {
        let (scheme, rest) = uri.split_once("://").ok_or_else(|| format!("{uri:?} is not an address"))?;
        let (target, query) = rest.split_once('?').unwrap_or((rest, ""));
        let options = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.into(), unescape(v))).collect();
        Ok(Self { scheme: scheme.into(), target: unescape(target), options })
    }
}

fn unescape(s: &str) -> String {
    let (mut out, mut b) = (vec![], s.as_bytes());
    while let [first, rest @ ..] = b {
        let hex = rest.get(..2).filter(|h| *first == b'%' && h.iter().all(u8::is_ascii_hexdigit)).and_then(|h| str::from_utf8(h).ok());
        if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            out.push(v);
            b = &rest[2..];
        } else {
            out.push(*first);
            b = rest;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `24MHz`, `500 kHz`, `1000000`.
pub fn hertz(s: &str) -> Option<u32> {
    let s = s.trim().to_ascii_lowercase();
    let s = s.strip_suffix("hz").unwrap_or(&s).trim_end();
    let (number, unit) = match s.strip_suffix(['k', 'm']) {
        Some(n) => (n.trim_end(), if s.ends_with('k') { 1e3 } else { 1e6 }),
        None => (s, 1.0),
    };
    let hz = number.parse::<f64>().ok()? * unit;
    (hz >= 1.0 && hz <= u32::MAX as f64).then_some(hz.round() as u32)
}
pub fn rate_text(hz: u32) -> String {
    match hz {
        1_000_000.. => format!("{} MHz", hz as f64 / 1e6),
        1_000.. => format!("{} kHz", hz as f64 / 1e3),
        _ => format!("{hz} Hz"),
    }
}

/// `D0=SCL,D1`: channels, each with the net it is on. Sorted by number, no doubles.
/// `number` reads a channel, or says why it cannot.
pub fn channels(spec: &str, number: impl Fn(&str) -> Result<usize, String>) -> Result<Vec<(usize, String)>, String> {
    let mut list: Vec<(usize, String)> = vec![];
    for item in spec.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        let (ch, name) = item.split_once('=').map_or((item, item), |(c, n)| (c.trim(), n.trim()));
        let n = number(ch)?;
        if list.iter().any(|c| c.0 == n) {
            return Err(format!("{ch} is listed twice"));
        }
        list.push((n, if name.is_empty() { ch } else { name }.into()));
    }
    if list.is_empty() {
        return Err("choose at least one channel".into());
    }
    list.sort();
    Ok(list)
}

/// Finds the samples in which a selected bit changed.
pub struct SampleEdges {
    /// Line states for each value of each byte of a sample.
    map: Vec<[u32; 256]>,
    last: Option<u32>,
    index: u64,
}
impl SampleEdges {
    /// Samples take `unit` bytes, lowest bits first. Line `i` is bit `bits[i]`.
    pub fn new(unit: usize, bits: impl IntoIterator<Item = usize>) -> Self {
        let mut map = vec![[0; 256]; unit];
        for (line, bit) in bits.into_iter().enumerate() {
            for (v, m) in map[bit / 8].iter_mut().enumerate() {
                *m |= ((v >> (bit % 8) & 1) as u32) << line;
            }
        }
        Self { map, last: None, index: 0 }
    }
    /// Number of the next sample.
    pub fn index(&self) -> u64 {
        self.index
    }
    /// Step over samples that were never seen. The next one counts as an edge, so the
    /// state is known again after the hole.
    pub fn skip(&mut self, samples: u64) {
        self.index += samples;
        self.last = None;
    }
    /// Returns how many bytes were whole samples.
    pub fn feed(&mut self, buf: &[u8], edge: impl FnMut(u64, u32)) -> usize {
        match *self.map.as_slice() {
            [a] => self.scan::<1>(buf, |s| a[s[0] as usize], edge),
            [a, b] => self.scan::<2>(buf, |s| a[s[0] as usize] | b[s[1] as usize], edge),
            [a, b, c, d] => self.scan::<4>(buf, |s| a[s[0] as usize] | b[s[1] as usize] | c[s[2] as usize] | d[s[3] as usize], edge),
            _ => unreachable!("samples have 1, 2 or 4 bytes"),
        }
    }
    fn scan<const N: usize>(&mut self, buf: &[u8], state: impl Fn(&[u8; N]) -> u32, mut edge: impl FnMut(u64, u32)) -> usize {
        let samples = buf.as_chunks::<N>().0;
        let mut last = self.last;
        for (i, s) in samples.iter().enumerate() {
            let v = state(s);
            if last != Some(v) {
                edge(self.index + i as u64, v);
                last = Some(v);
            }
        }
        self.last = last;
        self.index += samples.len() as u64;
        samples.len() * N
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_rates() {
        let a = Address::parse("fx2://1.5?rate=4MHz&channels=D0=R%26D,D1=100%").unwrap();
        assert_eq!((a.scheme.as_str(), a.target.as_str()), ("fx2", "1.5"));
        assert_eq!(a.options[1], ("channels".into(), "D0=R&D,D1=100%".into()));
        assert!(Address::parse("fx2").is_err());
        assert_eq!(
            [hertz("500 kHz"), hertz("1000000"), hertz("-1"), hertz("nan"), hertz("0")],
            [Some(500_000), Some(1_000_000), None, None, None]
        );
    }

    #[test]
    fn unselected_bits_leave_no_edge() {
        let mut e = SampleEdges::new(1, [1, 7]);
        let mut got = vec![];
        assert_eq!(e.feed(&[0, 1, 2, 0x80, 0x82], |t, v| got.push((t, v))), 5);
        assert_eq!(got, [(0, 0), (2, 1), (3, 2), (4, 3)]);
        got.clear();
        e.skip(10);
        e.feed(&[0x82], |t, v| got.push((t, v)));
        assert_eq!(got, [(15, 3)], "after a hole the state is told again");
        // Two bytes per sample, the last one cut in half.
        got.clear();
        assert_eq!(SampleEdges::new(2, [0, 9]).feed(&[0, 0, 1, 2, 1], |t, v| got.push((t, v))), 4);
        assert_eq!(got, [(0, 0), (1, 3)]);
        got.clear();
        SampleEdges::new(4, [31, 0]).feed(&[0, 0, 0, 0x80, 1, 0, 0, 0], |t, v| got.push((t, v)));
        assert_eq!(got, [(0, 1), (1, 2)]);
    }
}
