//! Which cards have a Vulkan driver, and which of them the engine uses.
//!
//! Looking at them loads the drivers but no engine, and can be done on any thread.
//!
//! UNTESTED: every card that is not in [`TESTED`], AMD's and Intel's above all.
//! - Done: any card with a Vulkan driver can be chosen, separate ones first.
//! - Known: the RTX 3080 Ti is right and fast enough. Mesa's software driver
//!   calculates correctly up to a window of 5 s, far too slowly to use.
//! - Unknown: everything about other cards.
//! - Left: `docs/gpu-support.md`, "Making a report" and "What is left to do".

use std::fmt;
use std::path::Path;

use crate::{Error, Result};

/// Names another card than the one chosen, spelled as CubeCL does.
pub const CARD_VARIABLE: &str = "CUBECL_WGPU_DEFAULT_DEVICE";

/// The cards on which stem removal was tested, by the PCI numbers of maker and
/// model. One is added once a report from it is complete: the self-test passes at
/// every window, and an hour of playing has no late hops.
const TESTED: [(u32, u32); 1] = [
    // GeForce RTX 3080 Ti
    (0x10de, 0x2208),
];
const NVIDIA: u32 = 0x10de;

/// What is known about the card that an engine would use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardCheck {
    /// Or no card is needed.
    Tested,
    /// Its name. It may work.
    Untested(String),
    /// No card can be used, and why.
    Unusable(String),
}

/// Judges the cards that may be used, given as maker, model and name. One that
/// was not tested is enough.
pub(crate) fn check_cards(cards: &[(u32, u32, String)]) -> CardCheck {
    let untested =
        |(vendor, device, _): &&(u32, u32, String)| !TESTED.contains(&(*vendor, *device));
    match (cards, cards.iter().find(untested)) {
        ([], _) => CardCheck::Unusable(Error::NoCard("an Nvidia card").to_string()),
        (_, Some((_, _, name))) => CardCheck::Untested(name.clone()),
        (_, None) => CardCheck::Tested,
    }
}

/// Nvidia's graphics cards. CUDA itself is not asked, because that would load
/// it into a program that may never use it.
pub(crate) fn nvidia_cards(devices: &Path) -> Vec<(u32, u32, String)> {
    let entries = std::fs::read_dir(devices).into_iter().flatten().flatten();
    let card = |entry: std::fs::DirEntry| {
        let number = |file: &str| {
            let text = std::fs::read_to_string(entry.path().join(file)).ok()?;
            u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
        };
        // Class 3 is a display controller.
        if number("vendor")? != NVIDIA || number("class")? >> 16 != 3 {
            return None;
        }
        let device = number("device")?;
        let slot = entry.file_name();
        let about = Path::new("/proc/driver/nvidia/gpus").join(slot);
        let about = std::fs::read_to_string(about.join("information")).unwrap_or_default();
        let model = about.lines().find_map(|line| line.strip_prefix("Model:"));
        let name = model.map_or_else(
            || format!("Nvidia card {device:04x}"),
            |model| model.trim().to_owned(),
        );
        Some((NVIDIA, device, name))
    };
    entries.filter_map(card).collect()
}

const NO_CARD: Error = Error::NoCard("a graphics card with a Vulkan driver");

/// In the order in which they are preferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CardKind {
    Separate,
    BuiltIn,
    Unknown,
    Virtual,
    /// Mesa's `llvmpipe`, which calculates on the processor.
    Software,
}

/// What a Vulkan driver says about a card. Its serial number is left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub kind: CardKind,
    /// PCI numbers of the maker and the model.
    pub vendor: u32,
    pub device: u32,
    pub driver: String,
    pub driver_version: String,
    /// Newest version of Vulkan that the driver offers.
    pub vulkan: [u32; 3],
    /// Longest buffer in MiB that a kernel can use. A window of 7.8 s needs 221,
    /// and a card with less fails as if its memory were full.
    pub buffer_mib: u64,
}

impl Card {
    /// The same for every card of one model.
    pub(crate) fn id(&self) -> String {
        format!("{:x}-{:x}", self.vendor, self.device)
    }
}

impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            CardKind::Separate => "separate",
            CardKind::BuiltIn => "built in",
            CardKind::Virtual => "virtual",
            CardKind::Software => "software, on the processor",
            CardKind::Unknown => "unknown kind",
        };
        let [major, minor, patch] = self.vulkan;
        write!(
            f,
            "{} ({kind}, {:04x}:{:04x}), driver {} {}, Vulkan {major}.{minor}.{patch}, \
             buffers up to {} MiB",
            self.name, self.vendor, self.device, self.driver, self.driver_version, self.buffer_mib
        )
    }
}

/// What [`CARD_VARIABLE`] has to be for each card, in the same order.
pub fn card_names(cards: &[Card]) -> Vec<String> {
    let name = |(i, card): (usize, &Card)| {
        let before = &cards[..i];
        let number = before.iter().filter(|other| other.kind == card.kind);
        let number = number.count();
        match card.kind {
            CardKind::BuiltIn => format!("IntegratedGpu({number})"),
            CardKind::Virtual => format!("VirtualGpu({number})"),
            CardKind::Software => "Cpu".into(),
            // CubeCL looks for these when there is no separate one.
            CardKind::Separate | CardKind::Unknown => format!("DiscreteGpu({number})"),
        }
    };
    cards.iter().enumerate().map(name).collect()
}

/// The card that `wish` names, or else the first separate one, then the first
/// built in. Mesa's software driver is far too slow and has to be allowed.
pub fn choose_card(cards: &[Card], wish: Option<&str>, software: bool) -> Result<usize> {
    let usable = |i: &usize| (cards[*i].kind == CardKind::Software) == software;
    let mut usable = (0..cards.len()).filter(usable);
    match wish {
        Some(wish) if !software => {
            let names = card_names(cards);
            usable
                .find(|i| names[*i] == wish)
                .ok_or_else(|| Error::Engine(format!("{CARD_VARIABLE}={wish} names no card")))
        }
        _ => usable.min_by_key(|i| cards[*i].kind).ok_or(NO_CARD),
    }
}

/// What [`CARD_VARIABLE`] says.
pub fn card_wish() -> Option<String> {
    std::env::var(CARD_VARIABLE).ok()
}

/// Every card with a Vulkan driver, in the drivers' order.
#[cfg(not(feature = "vulkan"))]
pub fn cards() -> Vec<Card> {
    Vec::new()
}

/// Every card with a Vulkan driver, in the drivers' order.
#[cfg(feature = "vulkan")]
pub fn cards() -> Vec<Card> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });
    let adapters = instance.enumerate_adapters(wgpu::Backends::VULKAN);
    let card = |adapter: &wgpu::Adapter| {
        let info = adapter.get_info();
        Card {
            kind: match info.device_type {
                wgpu::DeviceType::DiscreteGpu => CardKind::Separate,
                wgpu::DeviceType::IntegratedGpu => CardKind::BuiltIn,
                wgpu::DeviceType::VirtualGpu => CardKind::Virtual,
                wgpu::DeviceType::Cpu => CardKind::Software,
                wgpu::DeviceType::Other => CardKind::Unknown,
            },
            name: info.name,
            vendor: info.vendor,
            device: info.device,
            driver: info.driver,
            driver_version: info.driver_info,
            vulkan: vulkan_version(adapter),
            buffer_mib: u64::from(adapter.limits().max_storage_buffer_binding_size) >> 20,
        }
    };
    adapters.iter().map(card).collect()
}

/// `wgpu` does not pass it on.
#[cfg(feature = "vulkan")]
fn vulkan_version(adapter: &wgpu::Adapter) -> [u32; 3] {
    // SAFETY: only reads a property, while the adapter and its instance live.
    let version = unsafe {
        adapter.as_hal::<wgpu::hal::api::Vulkan>().map(|adapter| {
            let instance = adapter.shared_instance().raw_instance();
            let properties = instance.get_physical_device_properties(adapter.raw_physical_device());
            properties.api_version
        })
    };
    let version = version.unwrap_or(0);
    [version >> 22 & 0x7f, version >> 12 & 0x3ff, version & 0xfff]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(kind: CardKind) -> Card {
        Card {
            name: format!("{kind:?}"),
            kind,
            vendor: 0x1002,
            device: 0x744c,
            driver: "radv".into(),
            driver_version: "Mesa".into(),
            vulkan: [1, 4, 0],
            buffer_mib: 4095,
        }
    }

    #[test]
    fn a_separate_card_comes_before_a_built_in_one() {
        use CardKind::{BuiltIn, Separate, Software, Unknown, Virtual};
        let choose = |kinds: &[CardKind], wish| {
            let cards: Vec<_> = kinds.iter().copied().map(card).collect();
            choose_card(&cards, wish, false)
        };
        let laptop = [Software, BuiltIn, Separate, Separate];
        assert_eq!(choose(&laptop, None).unwrap(), 2);
        assert_eq!(choose(&laptop, Some("DiscreteGpu(1)")).unwrap(), 3);
        assert_eq!(choose(&laptop, Some("IntegratedGpu(0)")).unwrap(), 1);
        assert_eq!(choose(&[Virtual, Unknown, BuiltIn], None).unwrap(), 2);
        assert_eq!(
            choose(&[BuiltIn, Unknown], Some("DiscreteGpu(0)")).unwrap(),
            1
        );

        let missing = choose(&laptop, Some("DiscreteGpu(2)")).unwrap_err();
        assert!(missing.to_string().contains("DiscreteGpu(2)"));
    }

    #[test]
    fn the_software_driver_is_only_used_when_allowed() {
        let cards = [card(CardKind::Software)];
        for wish in [None, Some("Cpu")] {
            assert!(choose_card(&cards, wish, false).is_err());
            assert_eq!(choose_card(&cards, wish, true).unwrap(), 0);
        }
        let cards = [card(CardKind::Separate), card(CardKind::Software)];
        assert_eq!(choose_card(&cards, None, true).unwrap(), 1);
        assert!(choose_card(&[], None, false).is_err());
    }

    #[test]
    fn only_listed_cards_count_as_tested() {
        let cards = |ids: &[(u32, u32)]| -> Vec<_> {
            let named = |(vendor, device): &(u32, u32)| (*vendor, *device, format!("{device:x}"));
            ids.iter().map(named).collect()
        };
        let check = |ids: &[(u32, u32)]| check_cards(&cards(ids));
        assert_eq!(check(&TESTED), CardCheck::Tested);
        // A Radeon, and lavapipe.
        for other in [(0x1002, 0x744c), (0x10005, 0)] {
            let name = format!("{:x}", other.1);
            assert_eq!(check(&[other]), CardCheck::Untested(name.clone()));
            assert_eq!(check(&[TESTED[0], other]), CardCheck::Untested(name));
        }
        assert!(matches!(check(&[]), CardCheck::Unusable(_)));
    }

    #[test]
    fn nvidias_cards_are_found_among_the_devices() {
        let folder = std::env::temp_dir().join(format!("oxitone-cards-{}", std::process::id()));
        let devices = [
            ("0000:77:00.0", "0x10de", "0x2704", "0x030000"),
            // Its sound output, and another maker's card.
            ("0000:77:00.1", "0x10de", "0x22bb", "0x040300"),
            ("0000:78:00.0", "0x1002", "0x744c", "0x030000"),
        ];
        for (slot, vendor, device, class) in devices {
            let folder = folder.join(slot);
            std::fs::create_dir_all(&folder).unwrap();
            for (file, text) in [("vendor", vendor), ("device", device), ("class", class)] {
                std::fs::write(folder.join(file), format!("{text}\n")).unwrap();
            }
        }
        let found = nvidia_cards(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(found, [(NVIDIA, 0x2704, "Nvidia card 2704".into())]);
    }

    #[test]
    fn a_card_is_described_without_what_tells_it_from_others_of_its_model() {
        let text = card(CardKind::Separate).to_string();
        assert_eq!(
            text,
            "Separate (separate, 1002:744c), driver radv Mesa, Vulkan 1.4.0, \
             buffers up to 4095 MiB"
        );
    }
}
