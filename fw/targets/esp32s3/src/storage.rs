//! Wi-Fi settings, kept in the first sector of the `nvs` partition that every
//! ESP-IDF partition table has. Reflashing the firmware leaves them alone.

use bbench_core_proto::protocol::NetConfig;
use bbench_net_tcp::{STORED_LEN, from_stored, to_stored};
use esp_bootloader_esp_idf::partitions::{DataPartitionSubType, FlashRegion, PARTITION_TABLE_MAX_LEN, PartitionType, read_partition_table};
use esp_hal::peripherals::FLASH;
use esp_storage::FlashStorage;

const SECTOR: u32 = FlashStorage::SECTOR_SIZE;

pub struct Settings {
    flash: FlashStorage<'static>,
}
impl Settings {
    pub fn new(flash: FLASH<'static>) -> Self {
        // The logic core is stopped while the flash is busy.
        Self { flash: FlashStorage::new(flash).multicore_auto_park() }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut FlashRegion<'_, '_>) -> Option<R>) -> Option<R> {
        let mut buf = [0; PARTITION_TABLE_MAX_LEN];
        let nvs =
            read_partition_table(&mut self.flash, &mut buf).ok()?.find_partition(PartitionType::Data(DataPartitionSubType::Nvs)).ok()??;
        f(&mut nvs.as_flash_region(&mut self.flash))
    }

    pub fn load<'a>(&mut self, buf: &'a mut [u8; STORED_LEN]) -> Option<NetConfig<'a>> {
        self.with(|r| r.read(0, buf).ok())?;
        from_stored(buf)
    }

    /// An empty name forgets. `None` if the flash refused.
    pub fn save(&mut self, c: &NetConfig<'_>) -> Option<()> {
        let bytes = to_stored(c)?;
        self.with(|r| {
            r.erase(0, SECTOR).ok()?;
            r.write(0, &bytes).ok()
        })
    }
}
