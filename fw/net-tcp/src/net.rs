//! Being a network probe: where it can be reached, and what it remembers.

use bbench_core_proto::{CaptureCore, FrameSink, Full, protocol::*};
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};

/// Written by whatever runs the radio, read by [`NetCore`]. Plain loads and
/// stores only, so it works on cores without atomic read-modify-write.
pub struct NetState {
    state: AtomicU8,
    ip: AtomicU32,
}
impl NetState {
    pub const fn new() -> Self {
        Self { state: AtomicU8::new(net_state::OFF), ip: AtomicU32::new(0) }
    }
    pub fn set(&self, state: u8, ip: [u8; 4]) {
        self.ip.store(u32::from_be_bytes(ip), Relaxed);
        self.state.store(state, Relaxed);
    }
    fn get(&self) -> (u8, [u8; 4]) {
        (self.state.load(Relaxed), self.ip.load(Relaxed).to_be_bytes())
    }
}
impl Default for NetState {
    fn default() -> Self {
        Self::new()
    }
}

/// Reports [`NetState`] when it changes, and every second for hosts that join later.
pub struct NetCore {
    shared: &'static NetState,
    port: u16,
    tick_hz: u32,
    sent: Option<(u8, [u8; 4])>,
    due: u64,
}
impl NetCore {
    pub const fn new(shared: &'static NetState, port: u16, tick_hz: u32) -> Self {
        Self { shared, port, tick_hz, sent: None, due: 0 }
    }
}
impl CaptureCore for NetCore {
    fn describe(&self, _: &mut ManifestWriter<'_>) {}
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        let is = self.shared.get();
        if self.sent != Some(is) || now >= self.due {
            let (state, ip) = is;
            out.emit(FrameType::NetStatus, 0, 0, now, &[&NetStatus { state, port: self.port, ip }.to_bytes()])?;
            (self.sent, self.due) = (Some(is), now + self.tick_hz as u64);
        }
        Ok(())
    }
}

/// How a target keeps [`NetConfig`] in flash: a tag, the length, the payload and
/// its CRC, padded for a word write.
pub const STORED_LEN: usize = (8 + NetConfig::MAX_LEN).next_multiple_of(4);
const TAG: [u8; 4] = *b"BBN1";

pub fn to_stored(c: &NetConfig<'_>) -> Option<[u8; STORED_LEN]> {
    let mut b = [0xFF; STORED_LEN];
    let n = c.write(&mut b[8..])?;
    b[..4].copy_from_slice(&TAG);
    b[4..6].copy_from_slice(&(n as u16).to_le_bytes());
    let crc = crc16(&b[8..8 + n]);
    b[6..8].copy_from_slice(&crc.to_le_bytes());
    Some(b)
}
/// `None` for erased, foreign or damaged flash.
pub fn from_stored(b: &[u8]) -> Option<NetConfig<'_>> {
    let mut r = Reader(b.strip_prefix(&TAG)?);
    let (n, crc) = (r.u16()? as usize, r.u16()?);
    let body = r.take(n).filter(|p| crc16(p) == crc)?;
    NetConfig::parse(body).filter(|c| !c.ssid.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbench_core_proto::{Bench, HostCommand, TxBuffer};

    #[test]
    fn stored_settings_survive_and_damage_is_noticed() {
        let c = NetConfig { ssid: "bench", password: "not-a-secret" };
        let mut b = to_stored(&c).unwrap();
        assert!(from_stored(&b).unwrap() == c);
        b[12] ^= 1;
        assert!(from_stored(&b).is_none());
        assert!(from_stored(&[0xFF; STORED_LEN]).is_none());
        assert!(from_stored(&to_stored(&NetConfig { ssid: "", password: "" }).unwrap()).is_none());
    }

    #[test]
    fn status_follows_changes_and_settings_need_the_flag() {
        static STATE: NetState = NetState::new();
        for flags in [0, device_flags::CAN_NET] {
            STATE.set(net_state::OFF, [0; 4]);
            let info = DeviceInfo { flags, tick_hz: 1000, boot_id: 1, uid: [0; 8], name: "t", firmware: "t" };
            let mut b = Bench::new(info, NetCore::new(&STATE, 7373, 1000));
            let status = |b: &mut Bench<NetCore>, t: u64| {
                let mut tx = TxBuffer::<4096>::new();
                b.poll(|| t, &mut tx);
                let mut v = vec![];
                Deframer::new().feed(tx.as_slice(), |f| {
                    if let Some(Payload::NetStatus(n)) = f.unwrap().decode() {
                        v.push((n.state, n.ip));
                    }
                });
                v
            };
            assert_eq!(status(&mut b, 1), [(net_state::OFF, [0; 4])]);
            assert_eq!(status(&mut b, 2), []);
            STATE.set(net_state::ONLINE, [10, 0, 0, 7]);
            assert_eq!(status(&mut b, 3), [(net_state::ONLINE, [10, 0, 0, 7])]);
            assert_eq!(status(&mut b, 1100), [(net_state::ONLINE, [10, 0, 0, 7])]);

            let (mut body, mut wire, mut asked) = ([0; NetConfig::MAX_LEN], [0; MAX_WIRE], 0);
            let n = NetConfig { ssid: "bench", password: "" }.write(&mut body).unwrap();
            let n = encode_frame(FrameHeaderV1::new(FrameType::NetConfig, 0, 0, 0, 0), &[&body[..n]], &mut wire).unwrap();
            b.on_rx(&wire[..n], 9, |c| asked += matches!(c, HostCommand::JoinNetwork(c) if c.ssid == "bench") as u32);
            assert_eq!(asked, (flags != 0) as u32);
        }
    }
}
