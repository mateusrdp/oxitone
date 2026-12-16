//! Card parameters (an ALSA card or a Bluetooth device) that decide where
//! audio can go: whether each route (speakers, a headphone jack) is plugged
//! in, and which node classes the active profile provides.

use libspa_sys as spa_sys;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::{Object, Value};
use pipewire::spa::utils::Id;

fn object_of(pod: &[u8], type_: u32) -> Option<Object> {
    match PodDeserializer::deserialize_any_from(pod).ok()? {
        (_, Value::Object(object)) if object.type_ == type_ => Some(object),
        _ => None,
    }
}

/// The card profile device a `Route` serves (a node's `card.profile.device`)
/// and whether it is available. `None` for anything else.
pub fn availability_of(route: &[u8]) -> Option<(i32, bool)> {
    let object = object_of(route, spa_sys::SPA_TYPE_OBJECT_ParamRoute)?;
    let mut device = None;
    let mut available = true;
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa_sys::SPA_PARAM_ROUTE_device, Value::Int(d)) => device = Some(*d),
            (spa_sys::SPA_PARAM_ROUTE_available, Value::Id(Id(a))) => {
                // "unknown" counts as available, as in WirePlumber.
                available = *a != spa_sys::SPA_PARAM_AVAILABILITY_no;
            }
            _ => {}
        }
    }
    Some((device?, available))
}

/// The node classes (`Audio/Sink`, `Audio/Source`) a `Profile` provides at
/// least one node of. An "off" profile provides none. `None` for anything
/// else.
pub fn profile_classes(profile: &[u8]) -> Option<Vec<String>> {
    let object = object_of(profile, spa_sys::SPA_TYPE_OBJECT_ParamProfile)?;
    let classes = object
        .properties
        .iter()
        .find(|p| p.key == spa_sys::SPA_PARAM_PROFILE_classes);
    let Some(classes) = classes else {
        return Some(Vec::new());
    };
    let Value::Struct(entries) = &classes.value else {
        return None;
    };
    // The first entry is the number of classes, each one a struct of the
    // class name, its node count and further key/value pairs.
    Some(
        entries
            .iter()
            .filter_map(|entry| match entry {
                Value::Struct(fields) => match fields.as_slice() {
                    [Value::String(class), Value::Int(count), ..] if *count > 0 => {
                        Some(class.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pipewire::spa::pod::serialize::PodSerializer;
    use pipewire::spa::pod::{Property, ValueArray};

    fn pod(type_: u32, id: u32, properties: Vec<Property>) -> Vec<u8> {
        let object = Value::Object(Object {
            type_,
            id,
            properties,
        });
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object).unwrap();
        cursor.into_inner()
    }

    fn route(properties: Vec<Property>) -> Vec<u8> {
        pod(
            spa_sys::SPA_TYPE_OBJECT_ParamRoute,
            spa_sys::SPA_PARAM_Route,
            properties,
        )
    }

    #[test]
    fn reads_the_device_and_its_availability() {
        let unplugged = route(vec![
            Property::new(spa_sys::SPA_PARAM_ROUTE_index, Value::Int(3)),
            Property::new(spa_sys::SPA_PARAM_ROUTE_device, Value::Int(1)),
            Property::new(
                spa_sys::SPA_PARAM_ROUTE_available,
                Value::Id(Id(spa_sys::SPA_PARAM_AVAILABILITY_no)),
            ),
        ]);
        assert_eq!(availability_of(&unplugged), Some((1, false)));
        let unknown = route(vec![
            Property::new(spa_sys::SPA_PARAM_ROUTE_device, Value::Int(4)),
            Property::new(
                spa_sys::SPA_PARAM_ROUTE_available,
                Value::Id(Id(spa_sys::SPA_PARAM_AVAILABILITY_unknown)),
            ),
        ]);
        assert_eq!(availability_of(&unknown), Some((4, true)));
    }

    #[test]
    fn other_objects_are_ignored() {
        let props = pod(
            spa_sys::SPA_TYPE_OBJECT_Props,
            spa_sys::SPA_PARAM_Props,
            vec![Property::new(
                spa_sys::SPA_PARAM_ROUTE_device,
                Value::Int(1),
            )],
        );
        assert_eq!(availability_of(&props), None);
        assert_eq!(profile_classes(&props), None);
    }

    #[test]
    fn a_route_without_a_device_is_ignored() {
        let bytes = route(vec![Property::new(
            spa_sys::SPA_PARAM_ROUTE_index,
            Value::Int(0),
        )]);
        assert_eq!(availability_of(&bytes), None);
    }

    /// A class entry as `alsa-acp-device.c` builds it.
    fn class(name: &str, count: i32) -> Value {
        Value::Struct(vec![
            Value::String(name.into()),
            Value::Int(count),
            Value::String("card.profile.devices".into()),
            Value::ValueArray(ValueArray::Int((0..count).collect())),
        ])
    }

    fn profile(properties: Vec<Property>) -> Vec<u8> {
        pod(
            spa_sys::SPA_TYPE_OBJECT_ParamProfile,
            spa_sys::SPA_PARAM_Profile,
            properties,
        )
    }

    #[test]
    fn reads_the_classes_a_profile_provides() {
        let duplex = profile(vec![
            Property::new(spa_sys::SPA_PARAM_PROFILE_index, Value::Int(2)),
            Property::new(
                spa_sys::SPA_PARAM_PROFILE_classes,
                Value::Struct(vec![
                    Value::Int(2),
                    class("Audio/Source", 1),
                    class("Audio/Sink", 2),
                ]),
            ),
        ]);
        assert_eq!(
            profile_classes(&duplex).unwrap(),
            ["Audio/Source", "Audio/Sink"]
        );
        let off = profile(vec![
            Property::new(spa_sys::SPA_PARAM_PROFILE_index, Value::Int(0)),
            Property::new(
                spa_sys::SPA_PARAM_PROFILE_classes,
                Value::Struct(vec![Value::Int(0)]),
            ),
        ]);
        assert_eq!(profile_classes(&off), Some(Vec::new()));
    }
}
