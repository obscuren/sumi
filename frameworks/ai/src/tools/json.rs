//! The arguments of a call as the model wrote them. `serde_json::Value` keeps the last of two equal
//! keys, so a program and a server could each act on another one. This keeps all.

use std::fmt;

use serde_core::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};
use sumi_proto::llm::ARGUMENTS_MAX;

/// The parts of an object, in their order.
pub(crate) type Object = Vec<(String, Json)>;

#[derive(Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    YesNo(bool),
    Number(Number),
    Text(String),
    List(Vec<Json>),
    Object(Object),
}

/// The arguments, or `None` if they are too long or not one JSON object.
pub(crate) fn arguments(text: &str) -> Option<Object> {
    if text.len() > ARGUMENTS_MAX {
        return None;
    }
    match serde_json::from_str(text) {
        Ok(Json::Object(object)) => Some(object),
        _ => None,
    }
}

/// A key that this object has twice itself, without a look at what is in it.
pub(crate) fn twice(object: &Object) -> Option<&str> {
    let mut keys = object.iter().enumerate();
    keys.find_map(|(at, (key, _))| {
        let known = object[..at].iter().any(|(other, _)| other == key);
        known.then_some(key.as_str())
    })
}

impl Json {
    /// A key that an object in it has twice, however deep.
    pub(crate) fn twice(&self) -> Option<&str> {
        match self {
            Json::List(all) => all.iter().find_map(Json::twice),
            Json::Object(object) => {
                twice(object).or_else(|| object.iter().find_map(|(_, value)| value.twice()))
            }
            _ => None,
        }
    }

    /// The same with `change` done to each key and each text. Of two equal keys the last one stays.
    pub(crate) fn value(&self, change: &impl Fn(&str) -> String) -> Value {
        match self {
            Json::Null => Value::Null,
            Json::YesNo(is) => (*is).into(),
            Json::Number(number) => number.clone().into(),
            Json::Text(text) => change(text).into(),
            Json::List(all) => all.iter().map(|one| one.value(change)).collect(),
            Json::Object(object) => {
                let parts = object.iter();
                parts
                    .map(|(key, value)| (change(key), value.value(change)))
                    .collect()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Json, D::Error> {
        from.deserialize_any(Whole)
    }
}

struct Whole;

impl<'de> Visitor<'de> for Whole {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_bool<E>(self, is: bool) -> Result<Json, E> {
        Ok(Json::YesNo(is))
    }

    fn visit_i64<E>(self, number: i64) -> Result<Json, E> {
        Ok(Json::Number(number.into()))
    }

    fn visit_u64<E>(self, number: u64) -> Result<Json, E> {
        Ok(Json::Number(number.into()))
    }

    fn visit_f64<E>(self, number: f64) -> Result<Json, E> {
        // `10.0` is an integer for a schema. All these have their exact place in 64 bits.
        if number.fract() == 0.0 && number.abs() <= 9e15 {
            return Ok(Json::Number((number as i64).into()));
        }
        // The parser gives no number without an end.
        Ok(Number::from_f64(number).map_or(Json::Null, Json::Number))
    }

    fn visit_str<E>(self, text: &str) -> Result<Json, E> {
        Ok(Json::Text(text.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut from: A) -> Result<Json, A::Error> {
        let mut all = Vec::new();
        while let Some(one) = from.next_element()? {
            all.push(one);
        }
        Ok(Json::List(all))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> Result<Json, A::Error> {
        let mut object = Object::new();
        while let Some(part) = from.next_entry()? {
            object.push(part);
        }
        Ok(Json::Object(object))
    }
}
