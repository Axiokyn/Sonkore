use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error, SeqAccess, Visitor},
    ser::{SerializeSeq, SerializeStruct},
};
use std::{borrow::Cow, num::NonZeroU32};
use zbus_names::{BusName, ErrorName, InterfaceName, MemberName, UniqueName};
use zvariant::{
    Endian, ObjectPath, Signature, Type, Value,
    serialized::{Data, Format},
};

use crate::message::{FieldCode, Header, Message};

/// A collection of [`Field`] instances.
///
/// [`Field`]: enum.Field.html
#[derive(Debug, Default, Clone, Type)]
#[zvariant(signature = "a(yv)")]
pub(crate) struct Fields<'f> {
    pub path: Option<ObjectPath<'f>>,
    pub interface: Option<InterfaceName<'f>>,
    pub member: Option<MemberName<'f>>,
    pub error_name: Option<ErrorName<'f>>,
    pub reply_serial: Option<NonZeroU32>,
    pub destination: Option<BusName<'f>>,
    pub sender: Option<UniqueName<'f>>,
    pub signature: Cow<'f, Signature>,
    pub unix_fds: Option<u32>,
}

impl Fields<'_> {
    /// Create an empty collection of fields.
    pub fn new() -> Self {
        Self::default()
    }
}

// Sonkore: a field with an unknown code used to be an error, that ended the
// connection (RUSTSEC-2026-0724, corrected in zbus 6.9 only). The D-Bus
// specification asks for them to be ignored, so they are skipped by their
// signature, without reading what they hold.
impl<'f> Fields<'f> {
    /// The known fields of the message `data`, whose fields take `len` bytes
    /// from `start` on, each on its own; `None` if there are no others.
    pub fn known<'a, 'b>(
        data: &Data<'a, 'b>,
        start: usize,
        len: usize,
    ) -> crate::Result<Option<Vec<Data<'a, 'b>>>> {
        let endian = data.context().endian();
        let end = start.checked_add(len).filter(|end| *end <= data.len());
        let bytes = end.map(|end| &data[..end]).ok_or_else(cut_short)?;
        let (mut known, mut others) = (Vec::new(), false);
        let mut pos = start;
        while pos < bytes.len() {
            let from = pos.next_multiple_of(8);
            let code = *bytes.get(from).ok_or_else(cut_short)?;
            pos = skip(bytes, from + 1, &Signature::Variant, endian, 0)?;
            if (FieldCode::Path as u8..=FieldCode::UnixFDs as u8).contains(&code) {
                known.push(data.slice(from..pos));
            } else {
                others = true;
            }
        }
        Ok(others.then_some(known))
    }

    /// The fields out of what [`Fields::known`] gave.
    pub fn read(known: &'f [Data<'_, '_>]) -> crate::Result<Self> {
        let mut fields = Self::new();
        for field in known {
            let ((code, value), _) = field.deserialize::<(FieldCode, Value<'f>)>()?;
            fields.set::<zvariant::Error>(code, value)?;
        }
        Ok(fields)
    }

    fn set<E: Error>(&mut self, code: FieldCode, value: Value<'f>) -> Result<(), E> {
        match code {
            FieldCode::Path => {
                self.path = Some(ObjectPath::try_from(value).map_err(E::custom)?)
            }
            FieldCode::Interface => {
                self.interface =
                    Some(InterfaceName::try_from(value).map_err(E::custom)?)
            }
            FieldCode::Member => {
                self.member = Some(MemberName::try_from(value).map_err(E::custom)?)
            }
            FieldCode::ErrorName => {
                self.error_name = Some(ErrorName::try_from(value).map_err(E::custom)?)
            }
            FieldCode::ReplySerial => {
                let value = u32::try_from(value)
                    .map_err(E::custom)
                    .and_then(|v| v.try_into().map_err(E::custom))?;
                self.reply_serial = Some(value)
            }
            FieldCode::Destination => {
                self.destination = Some(BusName::try_from(value).map_err(E::custom)?)
            }
            FieldCode::Sender => {
                self.sender = Some(UniqueName::try_from(value).map_err(E::custom)?)
            }
            FieldCode::Signature => {
                self.signature =
                    Cow::Owned(Signature::try_from(value).map_err(E::custom)?)
            }
            FieldCode::UnixFDs => {
                self.unix_fds = Some(u32::try_from(value).map_err(E::custom)?)
            }
        }
        Ok(())
    }
}

fn cut_short() -> crate::Error {
    crate::Error::Variant(zvariant::Error::custom("header fields that end too soon"))
}

/// Where the value that starts at `pos` (or after the padding there) ends.
fn skip(
    bytes: &[u8],
    pos: usize,
    signature: &Signature,
    endian: Endian,
    depth: u8,
) -> crate::Result<usize> {
    // The specification's limit: 32 arrays and 32 structures, and variants.
    if depth > 64 {
        return Err(zvariant::Error::MaxDepthExceeded(zvariant::MaxDepthExceeded::Container).into());
    }
    let align = |to: usize| pos.next_multiple_of(to);
    let length = |at: usize| {
        let four = bytes.get(at..at + 4).ok_or_else(cut_short)?;
        Ok::<_, crate::Error>(endian.read_u32(four) as usize)
    };
    let end = match signature {
        Signature::Unit => pos,
        Signature::U8 => pos + 1,
        Signature::I16 | Signature::U16 => align(2) + 2,
        Signature::Bool | Signature::I32 | Signature::U32 => align(4) + 4,
        #[cfg(unix)]
        Signature::Fd => align(4) + 4,
        Signature::I64 | Signature::U64 | Signature::F64 => align(8) + 8,
        Signature::Str | Signature::ObjectPath => align(4) + 4 + length(align(4))? + 1,
        Signature::Signature => pos + 1 + *bytes.get(pos).ok_or_else(cut_short)? as usize + 1,
        Signature::Variant => {
            let len = *bytes.get(pos).ok_or_else(cut_short)? as usize;
            let of = bytes.get(pos + 1..pos + 1 + len).ok_or_else(cut_short)?;
            let of = Signature::from_bytes(of).map_err(zvariant::Error::from)?;
            skip(bytes, pos + 1 + len + 1, &of, endian, depth + 1)?
        }
        Signature::Array(child) => {
            let len = length(align(4))?;
            (align(4) + 4).next_multiple_of(child.alignment(Format::DBus)) + len
        }
        Signature::Dict { .. } => (align(4) + 4).next_multiple_of(8) + length(align(4))?,
        Signature::Structure(members) => {
            let mut at = align(8);
            for member in members.iter() {
                at = skip(bytes, at, member, endian, depth + 1)?;
            }
            at
        }
        #[allow(unreachable_patterns)]
        _ => return Err(cut_short()),
    };
    if end > bytes.len() { Err(cut_short()) } else { Ok(end) }
}

impl Serialize for Fields<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(None)?;
        if let Some(path) = &self.path {
            seq.serialize_element(&(FieldCode::Path, Value::from(path)))?;
        }
        if let Some(interface) = &self.interface {
            seq.serialize_element(&(FieldCode::Interface, Value::from(interface.as_str())))?;
        }
        if let Some(member) = &self.member {
            seq.serialize_element(&(FieldCode::Member, Value::from(member.as_str())))?;
        }
        if let Some(error_name) = &self.error_name {
            seq.serialize_element(&(FieldCode::ErrorName, Value::from(error_name.as_str())))?;
        }
        if let Some(reply_serial) = self.reply_serial {
            seq.serialize_element(&(FieldCode::ReplySerial, Value::from(reply_serial.get())))?;
        }
        if let Some(destination) = &self.destination {
            seq.serialize_element(&(FieldCode::Destination, Value::from(destination.as_str())))?;
        }
        if let Some(sender) = &self.sender {
            seq.serialize_element(&(FieldCode::Sender, Value::from(sender.as_str())))?;
        }
        if !matches!(&*self.signature, Signature::Unit) {
            seq.serialize_element(&(FieldCode::Signature, SignatureSerializer(&self.signature)))?;
        }
        if let Some(unix_fds) = self.unix_fds {
            seq.serialize_element(&(FieldCode::UnixFDs, Value::from(unix_fds)))?;
        }
        seq.end()
    }
}

/// Our special serializer for [`Value::Signature`].
///
/// Normally `Value` would use the default serializer for `Signature`, which will include the `()`
/// for strucutures but for body signature, that's what what the D-Bus expects so we do the same as
/// `Value` here, except we serialize signature value as string w/o the `()`.
#[derive(Debug, Type)]
#[zvariant(signature = "v")]
struct SignatureSerializer<'a>(&'a Signature);

impl Serialize for SignatureSerializer<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut structure = serializer.serialize_struct("Variant", 2)?;

        structure.serialize_field("signature", &Signature::Signature)?;

        let signature_str = self.0.to_string_no_parens();
        structure.serialize_field("value", &signature_str)?;

        structure.end()
    }
}

impl<'de: 'f, 'f> Deserialize<'de> for Fields<'f> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_seq(FieldsVisitor)
    }
}

struct FieldsVisitor;

impl<'de> Visitor<'de> for FieldsVisitor {
    type Value = Fields<'de>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("D-Bus message header fields")
    }

    fn visit_seq<V>(self, mut visitor: V) -> Result<Fields<'de>, V::Error>
    where
        V: SeqAccess<'de>,
    {
        let mut fields = Fields::new();
        while let Some((code, value)) = visitor.next_element::<(FieldCode, Value<'de>)>()? {
            fields.set(code, value)?;
        }

        Ok(fields)
    }
}

/// A byte range of a field in a Message, used in [`QuickFields`].
///
/// Some invalid encodings (end = 0) are used to indicate "not cached" and "not present".
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FieldPos {
    start: u32,
    end: u32,
}

impl FieldPos {
    pub fn new_not_present() -> Self {
        Self { start: 1, end: 0 }
    }

    pub fn build(msg_buf: &[u8], field_buf: &str) -> Option<Self> {
        let buf_start = msg_buf.as_ptr() as usize;
        let field_start = field_buf.as_ptr() as usize;
        let offset = field_start.checked_sub(buf_start)?;
        if offset <= msg_buf.len() && offset + field_buf.len() <= msg_buf.len() {
            Some(Self {
                start: offset.try_into().ok()?,
                end: (offset + field_buf.len()).try_into().ok()?,
            })
        } else {
            None
        }
    }

    pub fn new<T>(msg_buf: &[u8], field: Option<&T>) -> Self
    where
        T: std::ops::Deref<Target = str>,
    {
        field
            .and_then(|f| Self::build(msg_buf, f.deref()))
            .unwrap_or_else(Self::new_not_present)
    }

    /// Reassemble a previously cached field.
    ///
    /// **NOTE**: The caller must ensure that the `msg_buff` is the same one `build` was called for.
    /// Otherwise, you'll get a panic.
    pub fn read<'m, T>(&self, msg_buf: &'m [u8]) -> Option<T>
    where
        T: TryFrom<&'m str>,
        T::Error: std::fmt::Debug,
    {
        match self {
            Self {
                start: 0..=1,
                end: 0,
            } => None,
            Self { start, end } => {
                let s = std::str::from_utf8(&msg_buf[(*start as usize)..(*end as usize)])
                    .expect("Invalid utf8 when reconstructing string");
                // We already check the fields during the construction of `Self`.
                T::try_from(s)
                    .map(Some)
                    .expect("Invalid field reconstruction")
            }
        }
    }
}

/// A cache of the Message header fields.
#[derive(Debug, Default, Clone)]
pub(crate) struct QuickFields {
    path: FieldPos,
    interface: FieldPos,
    member: FieldPos,
    error_name: FieldPos,
    reply_serial: Option<NonZeroU32>,
    destination: FieldPos,
    sender: FieldPos,
    signature: Signature,
    unix_fds: Option<u32>,
}

impl QuickFields {
    pub fn new(buf: &[u8], header: &Header<'_>) -> Self {
        Self {
            path: FieldPos::new(buf, header.path()),
            interface: FieldPos::new(buf, header.interface()),
            member: FieldPos::new(buf, header.member()),
            error_name: FieldPos::new(buf, header.error_name()),
            reply_serial: header.reply_serial(),
            destination: FieldPos::new(buf, header.destination()),
            sender: FieldPos::new(buf, header.sender()),
            signature: header.signature().clone(),
            unix_fds: header.unix_fds(),
        }
    }

    pub fn path<'m>(&self, msg: &'m Message) -> Option<ObjectPath<'m>> {
        self.path.read(msg.data())
    }

    pub fn interface<'m>(&self, msg: &'m Message) -> Option<InterfaceName<'m>> {
        self.interface.read(msg.data())
    }

    pub fn member<'m>(&self, msg: &'m Message) -> Option<MemberName<'m>> {
        self.member.read(msg.data())
    }

    pub fn error_name<'m>(&self, msg: &'m Message) -> Option<ErrorName<'m>> {
        self.error_name.read(msg.data())
    }

    pub fn reply_serial(&self) -> Option<NonZeroU32> {
        self.reply_serial
    }

    pub fn destination<'m>(&self, msg: &'m Message) -> Option<BusName<'m>> {
        self.destination.read(msg.data())
    }

    pub fn sender<'m>(&self, msg: &'m Message) -> Option<UniqueName<'m>> {
        self.sender.read(msg.data())
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    pub fn unix_fds(&self) -> Option<u32> {
        self.unix_fds
    }
}
