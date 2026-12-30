//! Typed streaming DTOs and custom `Deserialize` visitors for GGG Trade2 `/fetch` items
//! (zero `serde_json::Value` DOM allocation).

use std::borrow::Cow;

use serde::Deserialize;

pub(crate) fn normalize_trade_cat_root(k: &str) -> &str {
    let t = k.trim();
    if t.eq_ignore_ascii_case("weapons") {
        "weapon"
    } else if t.eq_ignore_ascii_case("accessories") {
        "accessory"
    } else if t.eq_ignore_ascii_case("jewels") {
        "jewel"
    } else if t.eq_ignore_ascii_case("maps") {
        "map"
    } else {
        t
    }
}

pub(crate) fn de_bool_or_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    struct BoolVis;
    impl<'de> serde::de::Visitor<'de> for BoolVis {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a bool, integer, or null")
        }
        fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(v != 0)
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(v != 0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
    }
    deserializer.deserialize_any(BoolVis)
}

fn de_string_or_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    struct StrVis;
    impl<'de> serde::de::Visitor<'de> for StrVis {
        type Value = String;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a string or null")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.to_string())
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }
    }
    deserializer.deserialize_any(StrVis)
}

pub(crate) fn de_vec_or_null<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct VecVis<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for VecVis<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a sequence or null")
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(64));
            while let Some(elem) = seq.next_element::<Option<T>>()? {
                if let Some(v) = elem {
                    out.push(v);
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(VecVis(std::marker::PhantomData))
}

pub(crate) fn de_opt_map_or_php_empty<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct MapOrEmptyVis<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapOrEmptyVis<T> {
        type Value = Option<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object, null, or PHP empty array []")
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Some)
        }
    }
    deserializer.deserialize_any(MapOrEmptyVis(std::marker::PhantomData))
}

pub(crate) struct OptLossyString(pub(crate) Option<String>);

impl<'de> Deserialize<'de> for OptLossyString {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LossyVis;
        impl<'de> serde::de::Visitor<'de> for LossyVis {
            type Value = OptLossyString;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string or ignorable non-string value")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptLossyString(Some(v.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptLossyString(Some(v)))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(OptLossyString(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(OptLossyString(None))
            }
        }
        deserializer.deserialize_any(LossyVis)
    }
}

struct CategorySubVal(Option<String>);

impl<'de> Deserialize<'de> for CategorySubVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SubVis;
        impl<'de> serde::de::Visitor<'de> for SubVis {
            type Value = CategorySubVal;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a subcategory string, array of strings, or null")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                let t = v.trim();
                Ok(CategorySubVal((!t.is_empty()).then(|| t.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                let t = v.trim();
                Ok(CategorySubVal((!t.is_empty()).then(|| t.to_string())))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut first = None;
                while let Some(elem) = seq.next_element::<OptLossyString>()? {
                    if let Some(s) = elem.0 {
                        let t = s.trim();
                        if !t.is_empty() {
                            first = Some(t.to_string());
                            break;
                        }
                    }
                }
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(CategorySubVal(first))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(CategorySubVal(None))
            }
        }
        deserializer.deserialize_any(SubVis)
    }
}

fn de_trade_category<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    struct CatVis;
    impl<'de> serde::de::Visitor<'de> for CatVis {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a category string, map {\"armour\":[\"boots\"]}, null, or []")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            Ok((!t.is_empty()).then(|| t.to_string()))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            let t = v.trim();
            Ok((!t.is_empty()).then(|| t.to_string()))
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out: Option<String> = None;
            while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                if out.is_none() && !k.trim().is_empty() {
                    let sub = map.next_value::<CategorySubVal>()?.0;
                    let k_norm = normalize_trade_cat_root(k.as_ref());
                    out = Some(match sub {
                        Some(s) => format!("{k_norm}.{s}"),
                        None => k_norm.to_string(),
                    });
                } else {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(CatVis)
}

struct PropScalar(String);

impl<'de> Deserialize<'de> for PropScalar {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScalarVis;
        impl<'de> serde::de::Visitor<'de> for ScalarVis {
            type Value = PropScalar;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a property scalar value")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(PropScalar(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(PropScalar(String::new()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(PropScalar(String::new()))
            }
        }
        deserializer.deserialize_any(ScalarVis)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchPropVal(pub(crate) String);

impl<'de> Deserialize<'de> for TradeFetchPropVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PropValVis;
        impl<'de> serde::de::Visitor<'de> for PropValVis {
            type Value = TradeFetchPropVal;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a scalar or [scalar, ...] property value tuple")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let first = seq
                    .next_element::<PropScalar>()?
                    .map(|s| s.0)
                    .unwrap_or_default();
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchPropVal(first))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
        }
        deserializer.deserialize_any(PropValVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchPropDto {
    #[serde(default, deserialize_with = "de_string_or_null")]
    pub(crate) name: String,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) values: Vec<TradeFetchPropVal>,
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchSocketDto {
    pub(crate) sock_type: Option<String>,
    pub(crate) attr: Option<String>,
    pub(crate) s_colour: Option<String>,
}

impl<'de> Deserialize<'de> for TradeFetchSocketDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SockVis;
        impl<'de> serde::de::Visitor<'de> for SockVis {
            type Value = TradeFetchSocketDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a socket object, string, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto {
                    sock_type: Some(v.to_string()),
                    attr: None,
                    s_colour: None,
                })
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto {
                    sock_type: Some(v),
                    attr: None,
                    s_colour: None,
                })
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                enum SockField {
                    Type,
                    Attr,
                    SColour,
                    Ignore,
                }
                impl<'de> Deserialize<'de> for SockField {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct FieldVis;
                        impl<'de> serde::de::Visitor<'de> for FieldVis {
                            type Value = SockField;
                            fn expecting(
                                &self,
                                f: &mut std::fmt::Formatter<'_>,
                            ) -> std::fmt::Result {
                                f.write_str("a socket field key")
                            }
                            fn visit_str<E: serde::de::Error>(
                                self,
                                v: &str,
                            ) -> Result<Self::Value, E> {
                                Ok(match v {
                                    "type" => SockField::Type,
                                    "attr" => SockField::Attr,
                                    "sColour" => SockField::SColour,
                                    _ => SockField::Ignore,
                                })
                            }
                        }
                        d.deserialize_identifier(FieldVis)
                    }
                }
                let mut out = TradeFetchSocketDto::default();
                while let Some(k) = map.next_key::<SockField>()? {
                    match k {
                        SockField::Type => out.sock_type = map.next_value::<OptLossyString>()?.0,
                        SockField::Attr => out.attr = map.next_value::<OptLossyString>()?.0,
                        SockField::SColour => out.s_colour = map.next_value::<OptLossyString>()?.0,
                        SockField::Ignore => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
        }
        deserializer.deserialize_any(SockVis)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchGrantedSkillDto(pub(crate) Option<String>);

impl<'de> Deserialize<'de> for TradeFetchGrantedSkillDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GsVis;
        impl<'de> serde::de::Visitor<'de> for GsVis {
            type Value = TradeFetchGrantedSkillDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a granted skill string, object, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(Some(v.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(Some(v)))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchGrantedSkillDto(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                enum GsField {
                    Values,
                    Ignore,
                }
                impl<'de> Deserialize<'de> for GsField {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct FieldVis;
                        impl<'de> serde::de::Visitor<'de> for FieldVis {
                            type Value = GsField;
                            fn expecting(
                                &self,
                                f: &mut std::fmt::Formatter<'_>,
                            ) -> std::fmt::Result {
                                f.write_str("a granted skill field key")
                            }
                            fn visit_str<E: serde::de::Error>(
                                self,
                                v: &str,
                            ) -> Result<Self::Value, E> {
                                Ok(if v == "values" {
                                    GsField::Values
                                } else {
                                    GsField::Ignore
                                })
                            }
                        }
                        d.deserialize_identifier(FieldVis)
                    }
                }
                struct FirstPropVal(Option<String>);
                impl<'de> Deserialize<'de> for FirstPropVal {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct Vis;
                        impl<'de> serde::de::Visitor<'de> for Vis {
                            type Value = FirstPropVal;
                            fn expecting(
                                &self,
                                f: &mut std::fmt::Formatter<'_>,
                            ) -> std::fmt::Result {
                                f.write_str("a sequence of property values or null")
                            }
                            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                                Ok(FirstPropVal(None))
                            }
                            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                                Ok(FirstPropVal(None))
                            }
                            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                                self,
                                mut seq: A,
                            ) -> Result<Self::Value, A::Error> {
                                let first = seq
                                    .next_element::<Option<TradeFetchPropVal>>()?
                                    .flatten()
                                    .map(|v| v.0)
                                    .filter(|s| !s.is_empty());
                                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                                Ok(FirstPropVal(first))
                            }
                            fn visit_map<A: serde::de::MapAccess<'de>>(
                                self,
                                mut map: A,
                            ) -> Result<Self::Value, A::Error> {
                                while map
                                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                                    .is_some()
                                {}
                                Ok(FirstPropVal(None))
                            }
                        }
                        d.deserialize_any(Vis)
                    }
                }
                let mut first: Option<String> = None;
                while let Some(k) = map.next_key::<GsField>()? {
                    match k {
                        GsField::Values => first = map.next_value::<FirstPropVal>()?.0,
                        GsField::Ignore => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(TradeFetchGrantedSkillDto(first))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(None))
            }
        }
        deserializer.deserialize_any(GsVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchModFlagsDto {
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) fractured: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) desecrated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) forgemarked: bool,
}

struct OptModFlags(Option<TradeFetchModFlagsDto>);

impl<'de> Deserialize<'de> for OptModFlags {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        de_opt_map_or_php_empty(deserializer).map(OptModFlags)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchModDto {
    pub(crate) text: String,
    pub(crate) domain: Option<String>,
    pub(crate) flags: TradeFetchModFlagsDto,
    pub(crate) is_object: bool,
}

impl<'de> Deserialize<'de> for TradeFetchModDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ModVis;
        impl<'de> serde::de::Visitor<'de> for ModVis {
            type Value = TradeFetchModDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a mod string, structured mod object, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto {
                    text: v.to_string(),
                    domain: None,
                    flags: TradeFetchModFlagsDto::default(),
                    is_object: false,
                })
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto {
                    text: v,
                    domain: None,
                    flags: TradeFetchModFlagsDto::default(),
                    is_object: false,
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchModDto::default())
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                enum ModField {
                    Description,
                    Text,
                    Domain,
                    Flags,
                    Ignore,
                }
                impl<'de> Deserialize<'de> for ModField {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct FieldVis;
                        impl<'de> serde::de::Visitor<'de> for FieldVis {
                            type Value = ModField;
                            fn expecting(
                                &self,
                                f: &mut std::fmt::Formatter<'_>,
                            ) -> std::fmt::Result {
                                f.write_str("a mod object field key")
                            }
                            fn visit_str<E: serde::de::Error>(
                                self,
                                v: &str,
                            ) -> Result<Self::Value, E> {
                                Ok(match v {
                                    "description" => ModField::Description,
                                    "text" => ModField::Text,
                                    "domain" => ModField::Domain,
                                    "flags" => ModField::Flags,
                                    _ => ModField::Ignore,
                                })
                            }
                        }
                        d.deserialize_identifier(FieldVis)
                    }
                }
                let mut desc: Option<String> = None;
                let mut text: Option<String> = None;
                let mut domain: Option<String> = None;
                let mut flags: Option<TradeFetchModFlagsDto> = None;
                while let Some(k) = map.next_key::<ModField>()? {
                    match k {
                        ModField::Description => desc = map.next_value::<OptLossyString>()?.0,
                        ModField::Text => text = map.next_value::<OptLossyString>()?.0,
                        ModField::Domain => domain = map.next_value::<OptLossyString>()?.0,
                        ModField::Flags => flags = map.next_value::<OptModFlags>()?.0,
                        ModField::Ignore => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(TradeFetchModDto {
                    text: desc.or(text).unwrap_or_default(),
                    domain,
                    flags: flags.unwrap_or_default(),
                    is_object: true,
                })
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto::default())
            }
        }
        deserializer.deserialize_any(ModVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchExtendedDto {
    #[serde(default, deserialize_with = "de_trade_category")]
    pub(crate) category: Option<String>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) subcategories: Vec<String>,
    #[serde(default)]
    pub(crate) pdps: Option<f64>,
    #[serde(default)]
    pub(crate) edps: Option<f64>,
    #[serde(default)]
    pub(crate) ar: Option<f64>,
    #[serde(default)]
    pub(crate) ev: Option<f64>,
    #[serde(default)]
    pub(crate) es: Option<f64>,
    #[serde(default)]
    pub(crate) prefixes: Option<u64>,
    #[serde(default)]
    pub(crate) suffixes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchItemDto {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default, rename = "baseType")]
    pub(crate) base_type: Option<String>,
    #[serde(default, rename = "typeLine")]
    pub(crate) type_line: Option<String>,
    #[serde(default)]
    pub(crate) ilvl: Option<i64>,
    #[serde(default, rename = "frameType")]
    pub(crate) frame_type: Option<u64>,
    #[serde(default)]
    pub(crate) rarity: Option<String>,
    #[serde(default)]
    pub(crate) identified: Option<bool>,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) corrupted: bool,
    #[serde(
        default,
        rename = "doubleCorrupted",
        deserialize_with = "de_bool_or_null"
    )]
    pub(crate) double_corrupted: bool,
    #[serde(
        default,
        rename = "double_corrupted",
        deserialize_with = "de_bool_or_null"
    )]
    pub(crate) double_corrupted_snake: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) duplicated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) mirrored: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) sanctified: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) fractured: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) desecrated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) is_forgemarked: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) forgemarked: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) is_exceptional: bool,
    #[serde(
        default,
        rename = "isExceptional",
        deserialize_with = "de_bool_or_null"
    )]
    pub(crate) is_exceptional_camel: bool,
    #[serde(default, deserialize_with = "de_trade_category")]
    pub(crate) category: Option<String>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) sockets: Vec<TradeFetchSocketDto>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) requirements: Vec<TradeFetchPropDto>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) properties: Vec<TradeFetchPropDto>,
    #[serde(default, rename = "grantedSkills", deserialize_with = "de_vec_or_null")]
    pub(crate) granted_skills: Vec<TradeFetchGrantedSkillDto>,
    #[serde(default, deserialize_with = "de_opt_map_or_php_empty")]
    pub(crate) extended: Option<TradeFetchExtendedDto>,
    #[serde(default, rename = "implicitMods", deserialize_with = "de_vec_or_null")]
    pub(crate) implicit_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "enchantMods", deserialize_with = "de_vec_or_null")]
    pub(crate) enchant_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "runeMods", deserialize_with = "de_vec_or_null")]
    pub(crate) rune_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "fracturedMods", deserialize_with = "de_vec_or_null")]
    pub(crate) fractured_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "explicitMods", deserialize_with = "de_vec_or_null")]
    pub(crate) explicit_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "craftedMods", deserialize_with = "de_vec_or_null")]
    pub(crate) crafted_mods: Vec<TradeFetchModDto>,
    #[serde(
        default,
        rename = "desecratedMods",
        deserialize_with = "de_vec_or_null"
    )]
    pub(crate) desecrated_mods: Vec<TradeFetchModDto>,
}
