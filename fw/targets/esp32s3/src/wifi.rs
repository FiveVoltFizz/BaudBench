//! Keeps the probe on its network. Settings arrive over USB, see `storage.rs`.

use bbench_core_proto::protocol::{NetConfig, net_state};
use bbench_net_tcp::NetState;
use embassy_futures::join::join3;
use embassy_net::{Runner, Stack, StackResources};
use embassy_time::{Duration, Timer, with_timeout};
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{AuthenticationMethodConfig, Config, Interface, PowerSaveMode, WifiController};
use static_cell::StaticCell;

/// Read by the core that reports to the host.
pub static STATE: NetState = NetState::new();

/// Join the network and run `hosts` with it, for good. Only returns if the radio
/// does not take the settings.
pub async fn run(wifi: WIFI<'static>, c: &NetConfig<'_>, hosts: impl AsyncFnOnce(Option<Stack<'static>>)) -> Option<()> {
    let mut controller = WifiController::new(wifi, Default::default()).ok()?;
    let authentication = match c.password {
        "" => AuthenticationMethodConfig::Open,
        p => AuthenticationMethodConfig::Wpa2Personal(p.try_into().ok()?),
    };
    let station = StationConfig::default().with_ssid(c.ssid.try_into().ok()?).with_authentication(authentication);
    controller.set_config(&Config::Station(station)).ok()?;
    // Power saving parks the radio for up to 100 ms at a time, which ruins clock sync.
    let _ = controller.set_power_saving(PowerSaveMode::None);

    static RESOURCES: StaticCell<StackResources<3>> = StaticCell::new();
    let rng = Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;
    let (stack, mut runner): (_, Runner<'_, Interface>) = embassy_net::new(
        Interface::station(),
        embassy_net::Config::dhcpv4(Default::default()),
        RESOURCES.init(StackResources::new()),
        seed,
    );

    let link = async {
        STATE.set(net_state::JOINING, [0; 4]);
        loop {
            // An access point that accepts us but hands out no address is a failure too.
            let up =
                controller.connect_async().await.is_ok() && with_timeout(Duration::from_secs(15), stack.wait_config_up()).await.is_ok();
            if let (true, Some(a)) = (up, stack.config_v4()) {
                STATE.set(net_state::ONLINE, a.address.address().octets());
                let _ = controller.wait_for_disconnect_async().await;
                STATE.set(net_state::JOINING, [0; 4]);
            } else {
                STATE.set(net_state::FAILED, [0; 4]);
                let _ = controller.disconnect_async().await;
            }
            Timer::after(Duration::from_secs(2)).await;
        }
    };
    join3(runner.run(), link, hosts(Some(stack))).await;
    Some(())
}
