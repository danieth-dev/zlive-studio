use anyhow::{Result, anyhow};

#[derive(Debug, Clone, PartialEq)]
pub enum Amf0Value {
    Number(f64),
    Boolean(bool),
    String(String),
    Object(Vec<(String, Amf0Value)>),
    Null,
    Undefined,
    EcmaArray(Vec<(String, Amf0Value)>),
    StrictArray(Vec<Amf0Value>),
}

impl Amf0Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn get_prop(&self, key: &str) -> Option<&Amf0Value> {
        let props = match self {
            Self::Object(p) | Self::EcmaArray(p) => p,
            _ => return None,
        };
        props.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

pub fn encode_values(values: &[Amf0Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    for v in values {
        encode_value(v, &mut out);
    }
    out
}

pub fn encode_value(val: &Amf0Value, out: &mut Vec<u8>) {
    match val {
        Amf0Value::Number(n) => {
            out.push(0x00);
            out.extend_from_slice(&n.to_be_bytes());
        }
        Amf0Value::Boolean(b) => {
            out.push(0x01);
            out.push(u8::from(*b));
        }
        Amf0Value::String(s) => {
            let bytes = s.as_bytes();
            if bytes.len() <= u16::MAX as usize {
                out.push(0x02);
                out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
            } else {
                out.push(0x0C);
                out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            }
            out.extend_from_slice(bytes);
        }
        Amf0Value::Object(props) => {
            out.push(0x03);
            for (k, v) in props {
                encode_key(k, out);
                encode_value(v, out);
            }
            out.extend_from_slice(&[0x00, 0x00, 0x09]);
        }
        Amf0Value::Null => out.push(0x05),
        Amf0Value::Undefined => out.push(0x06),
        Amf0Value::EcmaArray(props) => {
            out.push(0x08);
            out.extend_from_slice(&(props.len() as u32).to_be_bytes());
            for (k, v) in props {
                encode_key(k, out);
                encode_value(v, out);
            }
            out.extend_from_slice(&[0x00, 0x00, 0x09]);
        }
        Amf0Value::StrictArray(items) => {
            out.push(0x0A);
            out.extend_from_slice(&(items.len() as u32).to_be_bytes());
            for item in items {
                encode_value(item, out);
            }
        }
    }
}

fn encode_key(key: &str, out: &mut Vec<u8>) {
    let bytes = key.as_bytes();
    let len = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(&bytes[..len]);
}

pub fn decode_values(data: &[u8]) -> Result<Vec<Amf0Value>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < data.len() {
        out.push(decode_value(data, &mut pos, 0)?);
    }
    Ok(out)
}

fn decode_value(data: &[u8], pos: &mut usize, depth: usize) -> Result<Amf0Value> {
    if depth > 16 {
        return Err(anyhow!("AMF0 nesting depth exceeded"));
    }
    let marker = read_u8(data, pos)?;
    match marker {
        0x00 => {
            let bytes = read_slice(data, pos, 8)?;
            Ok(Amf0Value::Number(f64::from_be_bytes(
                bytes.try_into().unwrap(),
            )))
        }
        0x01 => Ok(Amf0Value::Boolean(read_u8(data, pos)? != 0)),
        0x02 => {
            let len = read_u16(data, pos)? as usize;
            let bytes = read_slice(data, pos, len)?;
            Ok(Amf0Value::String(
                String::from_utf8_lossy(bytes).into_owned(),
            ))
        }
        0x03 => decode_object_entries(data, pos, depth + 1).map(Amf0Value::Object),
        0x05 => Ok(Amf0Value::Null),
        0x06 | 0x0D => Ok(Amf0Value::Undefined),
        0x07 => {
            let _ref_idx = read_u16(data, pos)?;
            Ok(Amf0Value::Null)
        }
        0x08 => {
            let _count_hint = read_u32(data, pos)?;
            decode_object_entries(data, pos, depth + 1).map(Amf0Value::EcmaArray)
        }
        0x0A => {
            let count = read_u32(data, pos)? as usize;
            let mut items = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                items.push(decode_value(data, pos, depth + 1)?);
            }
            Ok(Amf0Value::StrictArray(items))
        }
        0x0B => {
            // AMF0 Date: f64 ms + i16 tz offset
            let bytes = read_slice(data, pos, 8)?;
            let _tz = read_u16(data, pos)?;
            Ok(Amf0Value::Number(f64::from_be_bytes(
                bytes.try_into().unwrap(),
            )))
        }
        0x0C => {
            let len = read_u32(data, pos)? as usize;
            let bytes = read_slice(data, pos, len)?;
            Ok(Amf0Value::String(
                String::from_utf8_lossy(bytes).into_owned(),
            ))
        }
        other => Err(anyhow!("Unsupported AMF0 marker 0x{other:02X}")),
    }
}

fn decode_object_entries(
    data: &[u8],
    pos: &mut usize,
    depth: usize,
) -> Result<Vec<(String, Amf0Value)>> {
    let mut props = Vec::new();
    while *pos < data.len() {
        if *pos + 3 <= data.len()
            && data[*pos] == 0x00
            && data[*pos + 1] == 0x00
            && data[*pos + 2] == 0x09
        {
            *pos += 3;
            return Ok(props);
        }
        let key_len = read_u16(data, pos)? as usize;
        let key_bytes = read_slice(data, pos, key_len)?;
        let key = String::from_utf8_lossy(key_bytes).into_owned();
        let val = decode_value(data, pos, depth)?;
        props.push((key, val));
    }
    Ok(props)
}

fn read_u8(data: &[u8], pos: &mut usize) -> Result<u8> {
    let b = *data
        .get(*pos)
        .ok_or_else(|| anyhow!("Unexpected EOF in AMF0"))?;
    *pos += 1;
    Ok(b)
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16> {
    let s = read_slice(data, pos, 2)?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32> {
    let s = read_slice(data, pos, 4)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_slice<'a>(data: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| anyhow!("AMF0 length overflow"))?;
    if end > data.len() {
        return Err(anyhow!("Unexpected EOF in AMF0 slice (need {len} bytes)"));
    }
    let slice = &data[*pos..end];
    *pos = end;
    Ok(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_amf0_command_and_metadata_objects() {
        let orig = vec![
            Amf0Value::String("connect".to_string()),
            Amf0Value::Number(1.0),
            Amf0Value::Object(vec![
                ("app".to_string(), Amf0Value::String("live".to_string())),
                ("fpad".to_string(), Amf0Value::Boolean(false)),
                (
                    "fourCcList".to_string(),
                    Amf0Value::StrictArray(vec![Amf0Value::String("hvc1".to_string())]),
                ),
            ]),
            Amf0Value::Null,
        ];
        let encoded = encode_values(&orig);
        let decoded = decode_values(&encoded).expect("decode AMF0");
        assert_eq!(decoded, orig);
        assert_eq!(
            decoded[2].get_prop("app").and_then(Amf0Value::as_str),
            Some("live")
        );
    }
}
