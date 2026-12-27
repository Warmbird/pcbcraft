//! Checked JSON encoding for Python values. Rejects non-finite floats at any nesting
//! depth instead of letting serde_json silently convert NaN and infinities to null.
use rustpython_vm::{PyObjectRef, VirtualMachine, py_serde};
use serde::{Serialize, ser};
use serde_json::{Map, Number, Value};

pub fn to_string(vm: &VirtualMachine, obj: &PyObjectRef) -> Result<String, serde_json::Error> {
    let value = py_serde::PyObjectSerializer::new(vm, obj).serialize(StrictJson)?;
    serde_json::to_string(&value)
}

struct StrictJson;

struct StrictSeq(Vec<Value>);

struct StrictTupleVariant {
    variant: &'static str,
    items: Vec<Value>,
}

struct StrictMap {
    entries: Map<String, Value>,
    key: Option<String>,
}

struct StrictStructVariant {
    variant: &'static str,
    entries: Map<String, Value>,
}

impl ser::Serializer for StrictJson {
    type Ok = Value;
    type Error = serde_json::Error;
    type SerializeSeq = StrictSeq;
    type SerializeTuple = StrictSeq;
    type SerializeTupleStruct = StrictSeq;
    type SerializeTupleVariant = StrictTupleVariant;
    type SerializeMap = StrictMap;
    type SerializeStruct = StrictMap;
    type SerializeStructVariant = StrictStructVariant;

    fn serialize_bool(self, v: bool) -> Result<Value, Self::Error> {
        Ok(Value::Bool(v))
    }

    fn serialize_i8(self, v: i8) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_i16(self, v: i16) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_i32(self, v: i32) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_i64(self, v: i64) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_i128(self, v: i128) -> Result<Value, Self::Error> {
        if let Ok(n) = i64::try_from(v) {
            Ok(Value::from(n))
        } else if let Ok(n) = u64::try_from(v) {
            Ok(Value::from(n))
        } else {
            Err(ser::Error::custom("integer out of JSON range"))
        }
    }

    fn serialize_u8(self, v: u8) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_u16(self, v: u16) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_u32(self, v: u32) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_u64(self, v: u64) -> Result<Value, Self::Error> {
        Ok(Value::from(v))
    }

    fn serialize_u128(self, v: u128) -> Result<Value, Self::Error> {
        u64::try_from(v).map(Value::from).map_err(|_| ser::Error::custom("integer out of JSON range"))
    }

    fn serialize_f32(self, v: f32) -> Result<Value, Self::Error> {
        self.serialize_f64(f64::from(v))
    }

    fn serialize_f64(self, v: f64) -> Result<Value, Self::Error> {
        Number::from_f64(v).map(Value::Number).ok_or_else(|| ser::Error::custom("non-finite float is not valid JSON"))
    }

    fn serialize_char(self, v: char) -> Result<Value, Self::Error> {
        Ok(Value::String(v.to_string()))
    }

    fn serialize_str(self, v: &str) -> Result<Value, Self::Error> {
        Ok(Value::String(v.to_owned()))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<Value, Self::Error> {
        Ok(Value::Array(v.iter().map(|&b| Value::from(b)).collect()))
    }

    fn serialize_none(self) -> Result<Value, Self::Error> {
        Ok(Value::Null)
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Value, Self::Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Value, Self::Error> {
        Ok(Value::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Value, Self::Error> {
        Ok(Value::Null)
    }

    fn serialize_unit_variant(self, _name: &'static str, _variant_index: u32, variant: &'static str) -> Result<Value, Self::Error> {
        Ok(Value::String(variant.to_owned()))
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _name: &'static str, value: &T) -> Result<Value, Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Value, Self::Error> {
        let mut entries = Map::with_capacity(1);
        entries.insert(variant.to_owned(), value.serialize(self)?);
        Ok(Value::Object(entries))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Ok(StrictSeq(Vec::with_capacity(len.unwrap_or(0).min(1024))))
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Ok(StrictSeq(Vec::with_capacity(len.min(1024))))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Ok(StrictSeq(Vec::with_capacity(len.min(1024))))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Ok(StrictTupleVariant { variant, items: Vec::with_capacity(len.min(1024)) })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(StrictMap { entries: Map::new(), key: None })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(StrictMap { entries: Map::new(), key: None })
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Ok(StrictStructVariant { variant, entries: Map::new() })
    }
}

impl ser::SerializeSeq for StrictSeq {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        Ok(Value::Array(self.0))
    }
}

impl ser::SerializeTuple for StrictSeq {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        Ok(Value::Array(self.0))
    }
}

impl ser::SerializeTupleStruct for StrictSeq {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        Ok(Value::Array(self.0))
    }
}

impl ser::SerializeTupleVariant for StrictTupleVariant {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.items.push(value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        let mut entries = Map::with_capacity(1);
        entries.insert(self.variant.to_owned(), Value::Array(self.items));
        Ok(Value::Object(entries))
    }
}

impl ser::SerializeMap for StrictMap {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        let name = match key.serialize(StrictJson)? {
            Value::String(s) => s,
            Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
            _ => return Err(ser::Error::custom("key must be a string")),
        };
        self.key = Some(name);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key = self.key.take().ok_or_else(|| ser::Error::custom("map value serialized before key"))?;
        self.entries.insert(key, value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        Ok(Value::Object(self.entries))
    }
}

impl ser::SerializeStruct for StrictMap {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), Self::Error> {
        self.entries.insert(key.to_owned(), value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        Ok(Value::Object(self.entries))
    }
}

impl ser::SerializeStructVariant for StrictStructVariant {
    type Ok = Value;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), Self::Error> {
        self.entries.insert(key.to_owned(), value.serialize(StrictJson)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Self::Error> {
        let mut entries = Map::with_capacity(1);
        entries.insert(self.variant.to_owned(), Value::Object(self.entries));
        Ok(Value::Object(entries))
    }
}
