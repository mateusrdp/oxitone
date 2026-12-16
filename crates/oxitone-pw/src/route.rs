//! Device routes (ports on a card, such as speakers or a headphone jack) as
//! PipeWire's `Route` parameter carries them. Only availability is read: a
//! node whose route is unplugged is not where audio should go.

use libspa_sys as spa_sys;
use pipewire::spa::pod::Value;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::utils::Id;

/// The card profile device a `Route` serves (a node's `card.profile.device`)
/// and whether it is available. `None` for anything else.
pub fn availability_of(route: &[u8]) -> Option<(i32, bool)> {
    let (_, Value::Object(object)) = PodDeserializer::deserialize_any_from(route).ok()? else {
        return None;
    };
    if object.type_ != spa_sys::SPA_TYPE_OBJECT_ParamRoute {
        return None;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use pipewire::spa::pod::serialize::PodSerializer;
    use pipewire::spa::pod::{Object, Property};

    fn route(properties: Vec<Property>) -> Vec<u8> {
        let object = Value::Object(Object {
            type_: spa_sys::SPA_TYPE_OBJECT_ParamRoute,
            id: spa_sys::SPA_PARAM_Route,
            properties,
        });
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object).unwrap();
        cursor.into_inner()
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
        let object = Value::Object(Object {
            type_: spa_sys::SPA_TYPE_OBJECT_Props,
            id: spa_sys::SPA_PARAM_Props,
            properties: vec![Property::new(
                spa_sys::SPA_PARAM_ROUTE_device,
                Value::Int(1),
            )],
        });
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object).unwrap();
        assert_eq!(availability_of(&cursor.into_inner()), None);
    }

    #[test]
    fn a_route_without_a_device_is_ignored() {
        let bytes = route(vec![Property::new(
            spa_sys::SPA_PARAM_ROUTE_index,
            Value::Int(0),
        )]);
        assert_eq!(availability_of(&bytes), None);
    }
}
