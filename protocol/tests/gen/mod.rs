//! Generators shared by `bbench-protogen` and the conformance tests, which fail
//! when a checked-in artefact no longer matches the Rust definition.
use bbench_protocol::*;
use std::fmt::Write;

pub struct Vector {
    pub name: &'static str,
    pub header: FrameHeaderV1,
    pub payload: Vec<u8>,
}

fn v(name: &'static str, ty: FrameType, ch: u8, flags: u8, seq: u16, ticks: u64, payload: Vec<u8>) -> Vector {
    Vector { name, header: FrameHeaderV1 { len: payload.len() as u16, ..FrameHeaderV1::new(ty, ch, flags, seq, ticks) }, payload }
}

pub fn vectors() -> Vec<Vector> {
    let mut buf = [0u8; MAX_PAYLOAD];
    let dev = DeviceInfo { flags: 0, tick_hz: 1_000_000, boot_id: 0xB007_0001, uid: *b"BBENCH01", name: "bench-probe", firmware: "0.1.0" };
    let mut m = ManifestWriter::new(&mut buf, &dev);
    m.uart(0, "console", 115_200);
    m.gpio(4, "sideband", &["nRST", "PGOOD", "SCL", "SDA"]);
    m.adc(8, "VDD_3V3", Unit::Volt, 12, 1_611_328, 0);
    let n = m.finish().unwrap();
    let hello = buf[..n].to_vec();

    let mut e = EdgesWriter::new(1);
    e.begin(5_000, 0b1111);
    e.push(5_010, 0b1110);
    e.push(5_300, 0b1111);
    e.push(25_300, 0b0111);
    let edges = e.payload().to_vec();

    let mut uart = 868u32.to_le_bytes().to_vec();
    uart.extend_from_slice(b"boot: ok\r\n");
    let mut adc = (100u32 << 8).to_le_bytes().to_vec();
    for s in [0u16, 1, 2047, 2048, 4095] {
        adc.extend_from_slice(&s.to_le_bytes());
    }
    let mut big = 0u32.to_le_bytes().to_vec();
    big.extend((0..MAX_PAYLOAD - 4).map(|i| (i % 255) as u8 + 1));

    let mut net = vec![0; NetConfig::MAX_LEN];
    let n = NetConfig { ssid: "bench", password: "not-a-secret" }.write(&mut net).unwrap();
    net.truncate(n);

    let hello_can = {
        let mut m = ManifestWriter::new(&mut buf, &dev);
        m.can(12, "powertrain", 500_000, 2_000_000);
        let n = m.finish().unwrap();
        buf[..n].to_vec()
    };
    let mut c = CanWriter::new();
    let fd = can_flags::FD | can_flags::RATE_SWITCH;
    for (t, id, flags, len, data) in [
        (8_000, 0x0C0, 0, 4, &[0x1A, 0xF8, 0x00, 0x7D][..]),
        (8_300, 0x18FE_EE00, can_flags::EXTENDED, 2, &[0x7B, 0xFF]),
        (8_300, 0x321, can_flags::REMOTE, 8, &[]),
        (9_000, can_error::ACK as u32, can_flags::ERROR, 0, &[]),
        (9_500, 0x1A0, fd, 12, b"twelve bytes"),
    ] {
        assert!(c.push(t, &CanMessage { id, flags, len, data }));
    }

    vec![
        v("hello", FrameType::Hello, 0, 0, 0, 1_000, hello),
        v(
            "sync_reply",
            FrameType::Sync,
            0,
            sync_flags::REPLY,
            1,
            2_050,
            Sync { host_token: 0x0102_0304_0506_0708, rx_ticks: 2_000 }.to_bytes().to_vec(),
        ),
        v(
            "gap_ring_overflow",
            FrameType::Gap,
            0,
            0,
            2,
            9_000,
            Gap { reason: gap_reason::RING_OVERFLOW, lost: 512, start_ticks: 8_000 }.to_bytes().to_vec(),
        ),
        v("uart_text", FrameType::Uart, 0, 0, 3, 4_000, uart),
        v("edges_three", FrameType::Edges, 4, 0, 4, 5_000, edges),
        v("adc_five", FrameType::Adc, 8, 0, 5, 6_000, adc),
        v("hello_req_empty_payload", FrameType::HelloReq, 0, 0, 0xFFFF, 0, vec![]),
        v("uart_max_payload_no_zeros", FrameType::Uart, 1, uart_flags::OVERRUN, 6, u64::MAX, big),
        v("log_all_zero_run", FrameType::Log, 0, 0, 7, 0, vec![0; 300]),
        v(
            "net_status_online",
            FrameType::NetStatus,
            0,
            0,
            8,
            7_000,
            NetStatus { state: net_state::ONLINE, port: 7373, ip: [192, 168, 1, 50] }.to_bytes().to_vec(),
        ),
        v("net_config", FrameType::NetConfig, 0, 0, 0, 0, net),
        v("hello_can", FrameType::Hello, 0, 0, 9, 7_500, hello_can),
        v("can_five", FrameType::Can, 12, 0, 10, 8_000, c.payload().to_vec()),
    ]
}

pub fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        write!(s, "{x:02x}").unwrap();
        s
    })
}

pub fn vectors_json() -> String {
    let mut s = String::from("[\n");
    let all = vectors();
    for (i, v) in all.iter().enumerate() {
        let mut wire = [0u8; MAX_WIRE];
        let n = encode_frame(v.header, &[&v.payload], &mut wire).unwrap();
        let h = &v.header;
        write!(
            s,
            "  {{\"name\": \"{}\", \"type\": {}, \"channel\": {}, \"flags\": {}, \"seq\": {}, \"ticks\": \"{}\",\n   \"payload\": \"{}\",\n   \"wire\": \"{}\"}}{}\n",
            v.name, h.ty, h.channel, h.flags, h.seq, h.ticks, hex(&v.payload), hex(&wire[..n]),
            if i + 1 < all.len() { "," } else { "" }
        )
        .unwrap();
    }
    s + "]\n"
}

fn screaming(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

pub fn c_header() -> String {
    let mut types = String::new();
    for (t, name) in FrameType::ALL {
        writeln!(types, "#define BB_TYPE_{:<12} 0x{:02X}u", screaming(name), *t as u8).unwrap();
    }
    let consts = [
        ("BB_UART_FRAMING", uart_flags::FRAMING),
        ("BB_UART_PARITY", uart_flags::PARITY),
        ("BB_UART_OVERRUN", uart_flags::OVERRUN),
        ("BB_UART_BREAK", uart_flags::BREAK),
        ("BB_UART_TX", uart_flags::TX),
        ("BB_SYNC_REPLY", sync_flags::REPLY),
        ("BB_DEV_HOST_CLOCK", device_flags::HOST_CLOCK),
        ("BB_DEV_CAN_TX", device_flags::CAN_TX),
        ("BB_DEV_CAN_NET", device_flags::CAN_NET),
        ("BB_NET_OFF", net_state::OFF),
        ("BB_NET_JOINING", net_state::JOINING),
        ("BB_NET_ONLINE", net_state::ONLINE),
        ("BB_NET_FAILED", net_state::FAILED),
        ("BB_GAP_RING_OVERFLOW", gap_reason::RING_OVERFLOW),
        ("BB_GAP_HW_OVERRUN", gap_reason::HW_OVERRUN),
        ("BB_GAP_LINK_LOSS", gap_reason::LINK_LOSS),
        ("BB_GAP_CAPTURE_STOPPED", gap_reason::CAPTURE_STOPPED),
        ("BB_STREAM_UART", StreamKind::Uart as u8),
        ("BB_STREAM_GPIO", StreamKind::Gpio as u8),
        ("BB_STREAM_ADC", StreamKind::Adc as u8),
        ("BB_STREAM_CAN", StreamKind::Can as u8),
        ("BB_CAN_EXTENDED", can_flags::EXTENDED),
        ("BB_CAN_REMOTE", can_flags::REMOTE),
        ("BB_CAN_FD", can_flags::FD),
        ("BB_CAN_RATE_SWITCH", can_flags::RATE_SWITCH),
        ("BB_CAN_PASSIVE", can_flags::PASSIVE),
        ("BB_CAN_ERROR", can_flags::ERROR),
        ("BB_CAN_ERR_STUFF", can_error::STUFF),
        ("BB_CAN_ERR_FORM", can_error::FORM),
        ("BB_CAN_ERR_ACK", can_error::ACK),
        ("BB_CAN_ERR_RECESSIVE", can_error::RECESSIVE),
        ("BB_CAN_ERR_DOMINANT", can_error::DOMINANT),
        ("BB_CAN_ERR_CRC", can_error::CRC),
        ("BB_CAN_ERR_OTHER", can_error::OTHER),
    ]
    .iter()
    .fold(String::new(), |mut s, (n, v)| {
        writeln!(s, "#define {n:<24} {v}u").unwrap();
        s
    });
    format!(
        r#"/* BaudBench wire ABI v1. GENERATED by bbench-protogen: do not edit. */
#ifndef BBENCH_PROTOCOL_H
#define BBENCH_PROTOCOL_H
#include <stddef.h>
#include <stdint.h>

#define BB_MAGIC_V1    0x{MAGIC_V1:02X}u
#define BB_HEADER_LEN  {HEADER_LEN}u
#define BB_MAX_PAYLOAD {MAX_PAYLOAD}u
#define BB_MAX_WIRE    {MAX_WIRE}u

{types}
{consts}
/* Little endian on the wire. Matches memory layout on LE targets. */
typedef struct {{
    uint8_t  magic;
    uint8_t  type;
    uint8_t  channel;
    uint8_t  flags;
    uint16_t seq;
    uint16_t len;
    uint64_t ticks;
}} bb_frame_header_v1_t;
typedef char bb_header_is_16_bytes[(sizeof(bb_frame_header_v1_t) == 16) ? 1 : -1];

/* CRC-16/CCITT-FALSE. Start with crc = 0xFFFF. */
static inline uint16_t bb_crc16(uint16_t crc, const uint8_t *p, size_t n) {{
    while (n--) {{
        crc ^= (uint16_t)((uint16_t)*p++ << 8);
        for (int i = 0; i < 8; i++)
            crc = (uint16_t)((crc & 0x8000u) ? ((uint32_t)crc << 1) ^ 0x1021u : (uint32_t)crc << 1);
    }}
    return crc;
}}

typedef struct {{ uint8_t *out; size_t len, at; uint8_t code; }} bb_cobs_t;

static inline void bb_cobs_close(bb_cobs_t *c) {{
    c->out[c->at] = c->code; c->at = c->len++; c->code = 1;
}}
static inline void bb_cobs_push(bb_cobs_t *c, const uint8_t *p, size_t n) {{
    while (n--) {{
        uint8_t b = *p++;
        if (c->code == 0xFFu) bb_cobs_close(c);
        if (b == 0) bb_cobs_close(c);
        else {{ c->out[c->len++] = b; c->code++; }}
    }}
}}

/* Encode one frame. `out` must hold BB_MAX_WIRE bytes. Returns the length with
 * the 0x00 delimiter, or 0 if the payload is too long. */
static inline size_t bb_encode_frame(bb_frame_header_v1_t h, const uint8_t *payload,
                                     uint16_t len, uint8_t *out) {{
    uint8_t head[16], tail[2];
    uint16_t crc;
    bb_cobs_t c = {{ out, 1, 0, 1 }};
    if (len > BB_MAX_PAYLOAD) return 0;
    head[0] = BB_MAGIC_V1; head[1] = h.type; head[2] = h.channel; head[3] = h.flags;
    head[4] = (uint8_t)h.seq; head[5] = (uint8_t)(h.seq >> 8);
    head[6] = (uint8_t)len;   head[7] = (uint8_t)(len >> 8);
    for (int i = 0; i < 8; i++) head[8 + i] = (uint8_t)(h.ticks >> (8 * i));
    crc = bb_crc16(bb_crc16(0xFFFFu, head, 16), payload, len);
    tail[0] = (uint8_t)crc; tail[1] = (uint8_t)(crc >> 8);
    bb_cobs_push(&c, head, 16);
    bb_cobs_push(&c, payload, len);
    bb_cobs_push(&c, tail, 2);
    out[c.at] = c.code;
    out[c.len++] = 0;
    return c.len;
}}

/* In-process probe plugin ABI. Export: const bb_plugin_api_t *bbench_plugin_v1(void);
 * read() returns wire bytes, 0 when idle, negative when the device is gone. */
#define BB_PLUGIN_ABI  {plugin_abi}u
typedef struct {{
    uint32_t  abi;
    void     *(*open)(const char *uri, char *err, size_t err_len);
    ptrdiff_t (*read)(void *h, uint8_t *buf, size_t len);
    ptrdiff_t (*write)(void *h, const uint8_t *buf, size_t len);
    void      (*close)(void *h);
}} bb_plugin_api_t;
#endif
"#,
        plugin_abi = plugin::PLUGIN_ABI
    )
}
