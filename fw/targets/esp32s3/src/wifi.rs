//! Joins the network named at build time and serves one host at a time:
//!
//! BBENCH_WIFI_SSID=bench BBENCH_WIFI_PASSWORD=secret cargo run --release --features wifi

use crate::capture::now;
use bbench_core_proto::{Bench, CaptureCore, HostCommand, TxBuffer};
use bbench_net_tcp::DEFAULT_PORT;
use core::cell::RefCell;
use embassy_futures::join::join3;
use embassy_net::tcp::TcpSocket;
use embassy_net::{Runner, StackResources};
use embassy_time::{Delay, Duration, Timer};
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_println::println;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{AuthenticationMethodConfig, Config, Interface, PowerSaveMode, WifiController};

const SSID: &str = env!("BBENCH_WIFI_SSID", "set BBENCH_WIFI_SSID to build with the wifi feature");
const PASSWORD: &str = env!("BBENCH_WIFI_PASSWORD", "set BBENCH_WIFI_PASSWORD to build with the wifi feature");

pub async fn serve<C: CaptureCore, const N: usize>(
    wifi: WIFI<'static>,
    bench: &RefCell<Bench<C>>,
    tx: &mut TxBuffer<N>,
    hw: impl Fn(HostCommand<'_>) + Copy,
) {
    let mut controller = WifiController::new(wifi, Default::default()).expect("radio starts");
    let authentication = match PASSWORD {
        "" => AuthenticationMethodConfig::Open,
        p => AuthenticationMethodConfig::Wpa2Personal(p.try_into().expect("password fits")),
    };
    let station = StationConfig::default().with_ssid(SSID.try_into().expect("network name fits")).with_authentication(authentication);
    controller.set_config(&Config::Station(station)).expect("network name and password are valid");
    // Power saving parks the radio for up to 100 ms at a time, which ruins clock sync.
    let _ = controller.set_power_saving(PowerSaveMode::None);

    let mut resources = StackResources::<3>::new();
    let rng = Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;
    let (stack, mut runner): (_, Runner<'_, Interface>) =
        embassy_net::new(Interface::station(), embassy_net::Config::dhcpv4(Default::default()), &mut resources, seed);

    let link = async {
        loop {
            if controller.connect_async().await.is_ok() {
                let _ = controller.wait_for_disconnect_async().await;
            }
            Timer::after(Duration::from_secs(1)).await;
        }
    };
    let serve = async {
        let (mut rx_buf, mut tx_buf) = ([0; 512], [0; 16 * 1024]);
        loop {
            stack.wait_config_up().await;
            if let Some(c) = stack.config_v4() {
                println!("connect to tcp://{}:{DEFAULT_PORT}", c.address.address());
            }
            let mut socket = TcpSocket::new(stack, &mut rx_buf, &mut tx_buf);
            // Frees the slot when a host vanishes without closing.
            socket.set_timeout(Some(Duration::from_secs(5)));
            socket.set_nagle_enabled(false);
            if socket.accept(DEFAULT_PORT).await.is_err() {
                continue;
            }
            {
                let (reader, writer) = socket.split();
                bbench_net_tcp::serve(bench, tx, reader, writer, Delay, now, hw).await;
            }
            socket.abort();
            let _ = socket.flush().await;
        }
    };
    join3(runner.run(), link, serve).await;
}
