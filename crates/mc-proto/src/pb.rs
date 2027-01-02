//! The minimal protobuf wire subset lyra's cloud channel uses.
//!
//! lyra's device-messaging channel speaks protobuf, but only two wire types ever
//! appear: varint (field type 0) and length-delimited (field type 2). Rather than
//! generating types with a build script, this module implements exactly that
//! subset, which keeps the encodings visible and testable, and makes it easy to
//! write fields in the same order a captured message does.
//!
//! Encoding and decoding both follow the protobuf rules that matter here:
//! field key is `(field_number << 3) | wire_type`, varints are LSB-first base-128,
//! and length-delimited payloads are prefixed with their varint length.

/// A protobuf field value this module supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    /// Wire type 0: an unsigned varint.
    Varint(u64),
    /// Wire type 2: a length-delimited byte string.
    Bytes(Vec<u8>),
    /// Wire type 2 holding UTF-8 text.
    Text(String),
    /// Wire type 5: a 32-bit little-endian fixed integer.
    Fixed32(u32),
}

/// Something that went wrong reading a protobuf message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PbError {
    /// The buffer ended in the middle of a value.
    #[error("truncated protobuf message")]
    Truncated,
    /// A varint used more than ten bytes, which cannot be a `u64`.
    #[error("varint is too long")]
    VarintTooLong,
    /// A wire type other than 0, 2, or 5 was encountered.
    #[error("unsupported wire type {0}")]
    UnsupportedWireType(u8),
    /// A length-delimited field claimed more bytes than remain.
    #[error("length-delimited field overruns the buffer")]
    LengthOverrun,
}

/// Writes fields into a protobuf message body.
#[derive(Debug, Default)]
pub struct Encoder {
    buffer: Vec<u8>,
}

impl Encoder {
    /// An empty encoder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a varint field.
    pub fn varint(&mut self, field: u32, value: u64) -> &mut Self {
        self.buffer
            .extend_from_slice(&encode_varint(u64::from(field) << 3));
        self.buffer.extend_from_slice(&encode_varint(value));
        self
    }

    /// Appends a length-delimited byte field.
    pub fn bytes(&mut self, field: u32, value: &[u8]) -> &mut Self {
        self.buffer
            .extend_from_slice(&encode_varint((u64::from(field) << 3) | 2));
        self.buffer
            .extend_from_slice(&encode_varint(value.len() as u64));
        self.buffer.extend_from_slice(value);
        self
    }

    /// Appends a wire-type-5 little-endian `fixed32` field.
    pub fn fixed32(&mut self, field: u32, value: u32) -> &mut Self {
        self.buffer
            .extend_from_slice(&encode_varint((u64::from(field) << 3) | 5));
        self.buffer.extend_from_slice(&value.to_le_bytes());
        self
    }

    /// Appends a length-delimited text field.
    pub fn text(&mut self, field: u32, value: &str) -> &mut Self {
        self.bytes(field, value.as_bytes())
    }

    /// Appends nothing if `value` is empty, which keeps optional fields absent
    /// rather than present-but-empty.
    pub fn opt_text(&mut self, field: u32, value: Option<&str>) -> &mut Self {
        if let Some(value) = value
            && !value.is_empty()
        {
            self.text(field, value);
        }
        self
    }

    /// The encoded bytes.
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.buffer
    }

    /// The encoded bytes without consuming the encoder.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.buffer
    }
}

/// A decoded field together with its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedField {
    /// The field number.
    pub number: u32,
    /// The value.
    pub value: Field,
}

/// Decodes a protobuf message body into its fields, in order.
pub fn decode(input: &[u8]) -> Result<Vec<DecodedField>, PbError> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < input.len() {
        let (key, used) = decode_varint(&input[offset..])?;
        offset += used;
        let wire_type = (key & 0x07) as u8;
        let number = u32::try_from(key >> 3).map_err(|_| PbError::VarintTooLong)?;
        match wire_type {
            0 => {
                let (value, used) = decode_varint(&input[offset..])?;
                offset += used;
                fields.push(DecodedField {
                    number,
                    value: Field::Varint(value),
                });
            }
            2 => {
                let (length, used) = decode_varint(&input[offset..])?;
                offset += used;
                let length = usize::try_from(length).map_err(|_| PbError::LengthOverrun)?;
                let end = offset.checked_add(length).ok_or(PbError::LengthOverrun)?;
                if end > input.len() {
                    return Err(PbError::LengthOverrun);
                }
                fields.push(DecodedField {
                    number,
                    value: Field::Bytes(input[offset..end].to_vec()),
                });
                offset = end;
            }
            5 => {
                let end = offset.checked_add(4).ok_or(PbError::Truncated)?;
                if end > input.len() {
                    return Err(PbError::Truncated);
                }
                let raw: [u8; 4] = input[offset..end]
                    .try_into()
                    .map_err(|_| PbError::Truncated)?;
                fields.push(DecodedField {
                    number,
                    value: Field::Fixed32(u32::from_le_bytes(raw)),
                });
                offset = end;
            }
            other => return Err(PbError::UnsupportedWireType(other)),
        }
    }
    Ok(fields)
}

/// Returns the last varint field with this number.
#[must_use]
pub fn varint(fields: &[DecodedField], number: u32) -> Option<u64> {
    fields.iter().rev().find_map(|field| match field {
        DecodedField {
            number: n,
            value: Field::Varint(value),
        } if *n == number => Some(*value),
        _ => None,
    })
}

/// Returns the last byte field with this number.
#[must_use]
pub fn bytes(fields: &[DecodedField], number: u32) -> Option<&[u8]> {
    fields.iter().rev().find_map(|field| match field {
        DecodedField {
            number: n,
            value: Field::Bytes(value),
        } if *n == number => Some(value.as_slice()),
        _ => None,
    })
}

/// Returns the last byte field with this number decoded as UTF-8.
#[must_use]
pub fn text(fields: &[DecodedField], number: u32) -> Option<String> {
    bytes(fields, number).and_then(|value| std::str::from_utf8(value).ok().map(str::to_owned))
}

/// Returns the last varint field with this number as a boolean.
#[must_use]
pub fn boolean(fields: &[DecodedField], number: u32) -> Option<bool> {
    varint(fields, number).map(|value| value != 0)
}

/// Returns the last `fixed32` field with this number.
#[must_use]
pub fn fixed32(fields: &[DecodedField], number: u32) -> Option<u32> {
    fields.iter().rev().find_map(|field| match field {
        DecodedField {
            number: n,
            value: Field::Fixed32(value),
        } if *n == number => Some(*value),
        _ => None,
    })
}

/// Encodes an unsigned integer as a protobuf varint.
#[must_use]
pub fn encode_varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    loop {
        let byte = u8::try_from(value & 0x7F).unwrap_or(0x7F);
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Decodes one varint, returning the value and how many bytes it used.
pub fn decode_varint(input: &[u8]) -> Result<(u64, usize), PbError> {
    let mut value = 0_u64;
    let mut shift = 0_u32;
    for (index, byte) in input.iter().enumerate() {
        if index >= 10 {
            return Err(PbError::VarintTooLong);
        }
        let payload = u64::from(byte & 0x7F);
        value |= payload.checked_shl(shift).ok_or(PbError::VarintTooLong)?;
        if byte & 0x80 == 0 {
            return Ok((value, index + 1));
        }
        shift += 7;
    }
    Err(PbError::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adler-32 style checks live elsewhere, but the varint round trip is the
    /// foundation everything else rests on, so it is tested across boundaries.
    #[test]
    fn varints_round_trip_across_boundaries() {
        for value in [
            0_u64,
            1,
            127,
            128,
            300,
            16_383,
            16_384,
            2_097_151,
            u32::from(u16::MAX).into(),
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            let encoded = encode_varint(value);
            let (decoded, used) = decode_varint(&encoded).expect("decode");
            assert_eq!(decoded, value, "value {value}");
            assert_eq!(used, encoded.len());
        }
    }

    #[test]
    fn field_keys_follow_the_protobuf_layout() {
        let mut encoder = Encoder::new();
        encoder.varint(1, 2);
        // field 1, wire type 0 -> key 0x08, then the value 0x02
        assert_eq!(encoder.as_slice(), &[0x08, 0x02]);
    }

    #[test]
    fn length_delimited_fields_carry_their_length() {
        let mut encoder = Encoder::new();
        encoder.text(3, "hi");
        // field 3, wire type 2 -> key 0x1A, length 2, "hi"
        assert_eq!(encoder.as_slice(), &[0x1A, 0x02, b'h', b'i']);
    }

    #[test]
    fn decoding_returns_fields_in_order() {
        let mut encoder = Encoder::new();
        encoder.varint(2, 7).text(5, "CBIND").varint(8, 2);
        let fields = decode(encoder.as_slice()).expect("decode");
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].number, 2);
        assert_eq!(fields[0].value, Field::Varint(7));
        assert_eq!(text(&fields, 5).as_deref(), Some("CBIND"));
        assert_eq!(varint(&fields, 8), Some(2));
    }

    #[test]
    fn decoded_duplicate_numbers_keep_the_last() {
        let mut encoder = Encoder::new();
        encoder.varint(4, 1).varint(4, 9);
        let fields = decode(encoder.as_slice()).expect("decode");
        assert_eq!(varint(&fields, 4), Some(9));
    }

    #[test]
    fn booleans_decode_from_varints() {
        let mut encoder = Encoder::new();
        encoder.varint(4, 1);
        let fields = decode(encoder.as_slice()).expect("decode");
        assert_eq!(boolean(&fields, 4), Some(true));
        assert_eq!(boolean(&fields, 9), None);
    }

    #[test]
    fn rejects_truncated_input() {
        assert_eq!(decode(&[0x08]), Err(PbError::Truncated));
        assert_eq!(decode(&[0x1A, 0x05, b'a']), Err(PbError::LengthOverrun));
    }

    #[test]
    fn rejects_unsupported_wire_types() {
        // field 1, wire type 3 (legacy start group) is not supported.
        assert_eq!(decode(&[0x0B]), Err(PbError::UnsupportedWireType(3)));
    }

    #[test]
    fn fixed32_round_trips_and_matches_captured_vector() {
        let captured = [0x0D_u8, 0x01, 0x10, 0x00, 0x00];
        let fields = decode(&captured).expect("decode captured fixed32");
        assert_eq!(fixed32(&fields, 1), Some(0x0000_1001));

        let mut encoder = Encoder::new();
        encoder.fixed32(1, 0x0000_1001);
        assert_eq!(encoder.as_slice(), &captured);

        assert_eq!(decode(&[0x0D, 0x01, 0x02]), Err(PbError::Truncated));
    }

    #[test]
    fn empty_optional_text_fields_are_omitted() {
        let mut encoder = Encoder::new();
        encoder.opt_text(6, Some(""));
        encoder.opt_text(7, None);
        assert_eq!(encoder.as_slice().len(), 0);
    }
}
