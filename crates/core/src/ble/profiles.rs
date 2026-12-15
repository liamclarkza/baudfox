//! Which of a device's services carries the bytes.

use btleplug::api::{CharPropFlags, Characteristic, Service};
use uuid::{Uuid, uuid};

use crate::ports::BleProfile;

/// Nordic UART Service (NUS).
pub fn nordic_uart() -> BleProfile {
    BleProfile {
        name: "Nordic UART (NUS)".into(),
        service: uuid!("6e400001-b5a3-f393-e0a9-e50e24dcca9e"),
        write: uuid!("6e400002-b5a3-f393-e0a9-e50e24dcca9e"),
        notify: uuid!("6e400003-b5a3-f393-e0a9-e50e24dcca9e"),
    }
}

/// HM-10 and other CC254x modules, which use one characteristic for both directions.
pub fn hm10() -> BleProfile {
    BleProfile {
        name: "HM-10 / CC254x (FFE0)".into(),
        service: from_short(0xffe0),
        write: from_short(0xffe1),
        notify: from_short(0xffe1),
    }
}

/// Microchip Transparent UART.
pub fn microchip() -> BleProfile {
    BleProfile {
        name: "Microchip Transparent UART".into(),
        service: uuid!("49535343-fe7d-4ae5-8fa9-9fafd205e455"),
        write: uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3"),
        notify: uuid!("49535343-1e4d-4bd9-ba61-23c647249616"),
    }
}

/// u-blox Serial Port Service (SPS), without its optional credit-based flow control.
pub fn ublox() -> BleProfile {
    BleProfile {
        name: "u-blox SPS".into(),
        service: uuid!("2456e1b9-26e2-8f83-e744-f34f01e9d701"),
        write: uuid!("2456e1b9-26e2-8f83-e744-f34f01e9d703"),
        notify: uuid!("2456e1b9-26e2-8f83-e744-f34f01e9d703"),
    }
}

/// Every profile known by name, in the order they are tried.
pub fn built_in() -> [BleProfile; 4] {
    [nordic_uart(), hm10(), microchip(), ublox()]
}

/// The known profile whose service is among these, as advertised by a device.
pub fn match_profile(services: &[Uuid]) -> Option<BleProfile> {
    built_in().into_iter().find(|profile| services.contains(&profile.service))
}

/// The usual way to write a UUID: `FFE0` for one assigned by the Bluetooth SIG, otherwise all of it in capitals.
pub fn short_uuid(uuid: Uuid) -> String {
    match to_short(uuid) {
        Some(short) => format!("{short:04X}"),
        None => uuid.to_string().to_uppercase(),
    }
}

/// The characteristics a connection uses.
#[derive(Clone, Debug)]
pub(super) struct Uart {
    pub profile: BleProfile,
    pub write: Characteristic,
    pub notify: Characteristic,
}

/// Picks the UART among a connected device's services: in the wanted service if there is one, otherwise in a known one,
/// otherwise in the likeliest that can be both written to and listened to.
pub(super) fn choose(services: &[Service], wanted: Option<&BleProfile>) -> Option<Uart> {
    if let Some(profile) = wanted {
        return find(services, profile).or_else(|| detect_in(services, profile.service));
    }
    let known = built_in();
    let exact = known.iter().find_map(|profile| find(services, profile));
    // Some modules use a known service with characteristics of their own, such as FFE0 with one for each direction.
    if let Some(uart) = exact.or_else(|| known.iter().find_map(|profile| detect_in(services, profile.service))) {
        return Some(uart);
    }
    let mut candidates: Vec<_> = services.iter().filter(|service| !is_standard(service.uuid)).collect();
    // The device's own order is not known here, so the likeliest go first.
    candidates.sort_by_key(|service| (unlikeliness(service.uuid), service.uuid));
    candidates.into_iter().find_map(detect)
}

const CAN_WRITE: CharPropFlags = CharPropFlags::WRITE.union(CharPropFlags::WRITE_WITHOUT_RESPONSE);
const CAN_LISTEN: CharPropFlags = CharPropFlags::NOTIFY.union(CharPropFlags::INDICATE);

/// The characteristics that the profile names, if they allow what the profile needs them for.
fn find(services: &[Service], profile: &BleProfile) -> Option<Uart> {
    services.iter().filter(|service| service.uuid == profile.service).find_map(|service| {
        let characteristic = |uuid, flags| {
            service.characteristics.iter().find(|c| c.uuid == uuid && c.properties.intersects(flags)).cloned()
        };
        Some(Uart {
            profile: profile.clone(),
            write: characteristic(profile.write, CAN_WRITE)?,
            notify: characteristic(profile.notify, CAN_LISTEN)?,
        })
    })
}

fn detect_in(services: &[Service], uuid: Uuid) -> Option<Uart> {
    services.iter().filter(|service| service.uuid == uuid).find_map(detect)
}

fn detect(service: &Service) -> Option<Uart> {
    let with = |flags| service.characteristics.iter().find(|c| c.properties.intersects(flags)).cloned();
    let notify = with(CAN_LISTEN)?;
    let write = with(CAN_WRITE)?;
    Some(Uart {
        profile: BleProfile {
            name: format!("Custom ({})", short_uuid(service.uuid)),
            service: service.uuid,
            write: write.uuid,
            notify: notify.uuid,
        },
        write,
        notify,
    })
}

/// Generic Access, Generic Attribute, Device Information and Battery, which nearly every device has.
fn is_standard(service: Uuid) -> bool {
    matches!(to_short(service), Some(0x1800 | 0x1801 | 0x180a | 0x180f))
}

fn unlikeliness(service: Uuid) -> u8 {
    /// Firmware update over MCUmgr. It looks just like a UART and often sits beside one.
    const MCUMGR: Uuid = uuid!("8d53dc1d-1db7-4cd3-868b-8a527460aa84");
    match to_short(service) {
        _ if service == MCUMGR => 3,
        Some(0xfe59) => 3, // Nordic firmware update
        None => 0,
        Some(0xfc00..) => 1, // the range given to companies, and used freely by module makers
        Some(_) => 2,
    }
}

const BASE: u128 = 0x00000000_0000_1000_8000_00805f9b34fb;

fn from_short(short: u16) -> Uuid {
    Uuid::from_u128(BASE | u128::from(short) << 96)
}

fn to_short(uuid: Uuid) -> Option<u16> {
    let high = uuid.as_u128() ^ BASE;
    if high << 32 != 0 {
        return None;
    }
    u16::try_from(high >> 96).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ble::fake::{characteristic, service};

    const NOTIFY: CharPropFlags = CharPropFlags::NOTIFY;
    const INDICATE: CharPropFlags = CharPropFlags::INDICATE;
    const WRITE: CharPropFlags = CharPropFlags::WRITE;
    const READ: CharPropFlags = CharPropFlags::READ;

    fn custom(n: u128) -> Uuid {
        Uuid::from_u128(0xa0000000_0000_4000_9000_000000000000 + n)
    }

    #[test]
    fn short_uuids_are_written_short_and_others_in_full() {
        assert_eq!(short_uuid(uuid!("0000ffe0-0000-1000-8000-00805f9b34fb")), "FFE0");
        assert_eq!(short_uuid(hm10().write), "FFE1");
        assert_eq!(short_uuid(nordic_uart().service), "6E400001-B5A3-F393-E0A9-E50E24DCCA9E");
        // A 32-bit assigned number has no four-digit form.
        assert_eq!(short_uuid(uuid!("0001ffe0-0000-1000-8000-00805f9b34fb")), "0001FFE0-0000-1000-8000-00805F9B34FB");
    }

    #[test]
    fn advertised_services_are_matched_to_a_known_profile() {
        assert_eq!(match_profile(&[custom(1), hm10().service]), Some(hm10()));
        assert_eq!(match_profile(&[custom(1)]), None);
        assert_eq!(match_profile(&[]), None);
    }

    #[test]
    fn a_known_profile_wins_over_an_unknown_service() {
        let nus = nordic_uart();
        let services = [
            service(custom(1), [characteristic(custom(2), WRITE | NOTIFY)]),
            service(nus.service, [characteristic(nus.write, WRITE), characteristic(nus.notify, NOTIFY)]),
        ];
        assert_eq!(choose(&services, None).map(|uart| uart.profile), Some(nus));
    }

    #[test]
    fn an_unknown_uart_is_detected_past_the_standard_services() {
        let services = [
            service(from_short(0x1800), [characteristic(from_short(0x2a00), WRITE | NOTIFY)]),
            service(from_short(0x180f), [characteristic(from_short(0x2a19), WRITE | NOTIFY)]),
            service(custom(1), [characteristic(custom(2), READ), characteristic(custom(3), NOTIFY)]),
            service(custom(4), [characteristic(custom(5), INDICATE), characteristic(custom(6), WRITE)]),
        ];
        let uart = choose(&services, None).expect("a UART");
        assert_eq!(uart.profile.service, custom(4));
        assert_eq!((uart.write.uuid, uart.notify.uuid), (custom(6), custom(5)));
        assert_eq!(uart.profile.name, format!("Custom ({})", short_uuid(custom(4))));
    }

    #[test]
    fn a_firmware_update_service_is_the_last_guess() {
        let update = uuid!("8d53dc1d-1db7-4cd3-868b-8a527460aa84");
        let both = [characteristic(custom(9), WRITE | NOTIFY)];
        let services = [service(update, both.clone()), service(from_short(0xfff0), both.clone())];
        assert_eq!(choose(&services, None).map(|uart| uart.profile.service), Some(from_short(0xfff0)));
        assert_eq!(choose(&services[..1], None).map(|uart| uart.profile.service), Some(update));
    }

    #[test]
    fn a_wanted_profile_is_not_replaced_by_another() {
        let nus = nordic_uart();
        let services = [service(nus.service, [characteristic(nus.write, WRITE), characteristic(nus.notify, NOTIFY)])];
        assert!(choose(&services, Some(&hm10())).is_none());
        assert!(choose(&services, Some(&nus)).is_some());
    }

    #[test]
    fn a_known_service_with_a_characteristic_for_each_direction_is_used_as_the_device_has_it() {
        let hm = hm10();
        let ffe2 = from_short(0xffe2);
        let write = WRITE | CharPropFlags::WRITE_WITHOUT_RESPONSE;
        let services = [
            service(custom(1), [characteristic(custom(2), WRITE | NOTIFY)]),
            service(hm.service, [characteristic(hm.notify, NOTIFY), characteristic(ffe2, write)]),
        ];
        for wanted in [None, Some(&hm)] {
            let uart = choose(&services, wanted).expect("a UART");
            assert_eq!((uart.write.uuid, uart.notify.uuid), (ffe2, hm.notify));
            let expected =
                BleProfile { name: "Custom (FFE0)".into(), service: hm.service, write: ffe2, notify: hm.notify };
            assert_eq!(uart.profile, expected);
            // What was found is remembered, and has to lead to the same place next time.
            assert_eq!(choose(&services, Some(&expected)).map(|uart| uart.profile), Some(expected));
        }
    }

    #[test]
    fn a_wanted_service_that_cannot_be_written_to_is_not_used() {
        let hm = hm10();
        let services = [
            service(hm.service, [characteristic(hm.notify, NOTIFY)]),
            service(custom(1), [characteristic(custom(2), WRITE | NOTIFY)]),
        ];
        assert!(choose(&services, Some(&hm)).is_none());
        assert_eq!(choose(&services, None).map(|uart| uart.profile.service), Some(custom(1)));
    }

    #[test]
    fn a_device_without_a_uart_has_none() {
        let services = [service(custom(1), [characteristic(custom(2), READ | NOTIFY)])];
        assert!(choose(&services, None).is_none());
    }
}
