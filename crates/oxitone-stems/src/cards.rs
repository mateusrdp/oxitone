//! Which cards have a Vulkan driver, and which of them the engine uses.
//!
//! Looking at them loads the drivers but no engine, and can be done on any thread.

use std::fmt;

use crate::{Error, Result};

/// Names another card than the one chosen, spelled as CubeCL does.
pub const CARD_VARIABLE: &str = "CUBECL_WGPU_DEFAULT_DEVICE";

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
    fn a_card_is_described_without_what_tells_it_from_others_of_its_model() {
        let text = card(CardKind::Separate).to_string();
        assert_eq!(
            text,
            "Separate (separate, 1002:744c), driver radv Mesa, Vulkan 1.4.0, \
             buffers up to 4095 MiB"
        );
    }
}
