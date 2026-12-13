//! Node volume as PipeWire's `Props` parameter carries it: a master
//! `volume` and one `channelVolumes` entry per channel, both linear gains
//! (what `pactl` shows as 70% is 0.7³ here).

use libspa_sys as spa_sys;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::{Object, Property, Value, ValueArray, serialize::PodSerializer};

/// Smallest gain taken as a device volume; below it the gain that cancels
/// the volume would not be finite.
pub const MIN_GAIN: f32 = 1e-3;

/// Props that give every one of `channels` the linear gain `gain`.
pub fn props_pod(gain: f32, channels: usize) -> Option<Vec<u8>> {
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Props,
        id: spa_sys::SPA_PARAM_Props,
        properties: vec![
            Property::new(spa_sys::SPA_PROP_volume, Value::Float(1.0)),
            Property::new(
                spa_sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(vec![gain; channels])),
            ),
        ],
    });
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object)
        .ok()
        .map(|(cursor, _)| cursor.into_inner())
}

/// The gain a `Props` parameter applies: the master volume times the mean
/// channel volume. A parameter that carries neither is at unity, and
/// `None` means it is not a `Props` object at all.
pub fn gain_of(props: &[u8]) -> Option<f32> {
    let (_, Value::Object(object)) = PodDeserializer::deserialize_any_from(props).ok()? else {
        return None;
    };
    let mut master = 1.0;
    let mut channels = 1.0;
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa_sys::SPA_PROP_volume, Value::Float(v)) => master = *v,
            (spa_sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v)))
                if !v.is_empty() =>
            {
                channels = v.iter().sum::<f32>() / v.len() as f32;
            }
            _ => {}
        }
    }
    Some(master * channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_props_read_back_as_the_same_gain() {
        let bytes = props_pod(0.343, 6).unwrap();
        assert!((gain_of(&bytes).unwrap() - 0.343).abs() < 1e-6);
        let bytes = props_pod(1.0, 2).unwrap();
        assert_eq!(gain_of(&bytes), Some(1.0));
    }

    #[test]
    fn master_and_channels_multiply_and_channels_average() {
        let object = Value::Object(Object {
            type_: spa_sys::SPA_TYPE_OBJECT_Props,
            id: spa_sys::SPA_PARAM_Props,
            properties: vec![
                Property::new(spa_sys::SPA_PROP_volume, Value::Float(0.5)),
                Property::new(
                    spa_sys::SPA_PROP_channelVolumes,
                    Value::ValueArray(ValueArray::Float(vec![0.4, 0.8])),
                ),
            ],
        });
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object).unwrap();
        let gain = gain_of(&cursor.into_inner()).unwrap();
        assert!((gain - 0.3).abs() < 1e-6, "{gain}");
    }

    #[test]
    fn a_parameter_without_volumes_is_unity_and_a_non_object_is_rejected() {
        let object = Value::Object(Object {
            type_: spa_sys::SPA_TYPE_OBJECT_Props,
            id: spa_sys::SPA_PARAM_Props,
            properties: vec![Property::new(spa_sys::SPA_PROP_mute, Value::Bool(false))],
        });
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object).unwrap();
        assert_eq!(gain_of(&cursor.into_inner()), Some(1.0));
        let (cursor, _) =
            PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Int(3)).unwrap();
        assert_eq!(gain_of(&cursor.into_inner()), None);
    }
}
