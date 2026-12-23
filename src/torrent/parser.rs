use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Result, anyhow};
use sha1::{Digest, Sha1};
use thiserror::Error;

use super::model::{Torrent, TorrentFile, TorrentInfo};

#[derive(Error, Debug)]
pub enum BencodeError {
    #[error("Invalid torrent: ambiguous info dictionary or excessive nesting")]
    InvalidInfo,
    #[error("Invalid bencode: unexpected end of data")]
    UnexpectedEnd,
    #[error("Invalid bencode: expected '{0}' but found '{1}'")]
    ExpectedChar(char, char),
    #[error("Invalid bencode: invalid integer")]
    InvalidInteger,
    #[error("Invalid bencode: invalid string length")]
    InvalidStringLength,
    #[error("Invalid bencode: string too long")]
    StringTooLong,
    #[error("Invalid torrent: missing required field '{0}'")]
    MissingField(&'static str),
    #[error("Invalid torrent: piece hashes do not match the declared size")]
    InvalidPiecesLength,
    #[error("Invalid torrent: expected a relative file path")]
    InvalidPath,
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Bencode value types
#[derive(Debug, Clone)]
enum BencodeValue {
    Integer(i64),
    ByteString(Vec<u8>),
    List(Vec<BencodeValue>),
    Dictionary(Vec<(Vec<u8>, BencodeValue)>),
}

/// Bencode parser
struct BencodeParser<'a> {
    data: &'a [u8],
    pos: usize,
    info_hash: Option<String>,
    depth: usize,
}

impl<'a> BencodeParser<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            info_hash: None,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.data.get(self.pos).map(|&b| b as char)
    }

    fn advance(&mut self) -> Option<char> {
        if self.pos < self.data.len() {
            let c = self.data[self.pos] as char;
            self.pos += 1;
            Some(c)
        } else {
            None
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), BencodeError> {
        match self.advance() {
            Some(c) if c == expected => Ok(()),
            Some(c) => Err(BencodeError::ExpectedChar(expected, c)),
            None => Err(BencodeError::UnexpectedEnd),
        }
    }

    fn parse(&mut self) -> Result<BencodeValue, BencodeError> {
        if self.depth >= 64 {
            return Err(BencodeError::InvalidInfo);
        }
        self.depth += 1;
        let result = match self.peek() {
            Some('i') => self.parse_integer(),
            Some('0'..='9') => self.parse_string(),
            Some('l') => self.parse_list(),
            Some('d') => self.parse_dictionary(),
            Some(c) => Err(BencodeError::ExpectedChar('i', c)),
            None => Err(BencodeError::UnexpectedEnd),
        };
        self.depth -= 1;
        result
    }

    fn parse_integer(&mut self) -> Result<BencodeValue, BencodeError> {
        self.expect('i')?;

        let mut num_str = String::new();
        let negative = if self.peek() == Some('-') {
            self.advance();
            true
        } else {
            false
        };

        while let Some(c) = self.peek() {
            if c == 'e' {
                self.advance();
                break;
            }
            if !c.is_ascii_digit() {
                return Err(BencodeError::InvalidInteger);
            }
            num_str.push(c);
            self.advance();
        }

        let mut num: i64 = num_str.parse().map_err(|_| BencodeError::InvalidInteger)?;
        if negative {
            num = -num;
        }

        Ok(BencodeValue::Integer(num))
    }

    fn parse_string(&mut self) -> Result<BencodeValue, BencodeError> {
        let mut len_str = String::new();

        while let Some(c) = self.peek() {
            if c == ':' {
                self.advance();
                break;
            }
            if !c.is_ascii_digit() {
                return Err(BencodeError::InvalidStringLength);
            }
            len_str.push(c);
            self.advance();
        }

        let len: usize = len_str
            .parse()
            .map_err(|_| BencodeError::InvalidStringLength)?;

        if len > self.data.len() - self.pos {
            return Err(BencodeError::StringTooLong);
        }

        let bytes = self.data[self.pos..self.pos + len].to_vec();
        self.pos += len;

        Ok(BencodeValue::ByteString(bytes))
    }

    fn parse_list(&mut self) -> Result<BencodeValue, BencodeError> {
        self.expect('l')?;

        let mut list = Vec::new();
        while self.peek() != Some('e') {
            list.push(self.parse()?);
        }
        self.expect('e')?;

        Ok(BencodeValue::List(list))
    }

    fn parse_dictionary(&mut self) -> Result<BencodeValue, BencodeError> {
        self.expect('d')?;

        let mut dict = Vec::new();
        while self.peek() != Some('e') {
            let key = match self.parse_string()? {
                BencodeValue::ByteString(bytes) => bytes,
                _ => return Err(BencodeError::ExpectedChar('s', 'd')),
            };
            let start = self.pos;
            let value = self.parse()?;
            if self.depth == 1 && key == b"info" {
                if self.info_hash.is_some() {
                    return Err(BencodeError::InvalidInfo);
                }
                self.info_hash = Some(format!("{:x}", Sha1::digest(&self.data[start..self.pos])));
            }
            dict.push((key, value));
        }
        self.expect('e')?;

        Ok(BencodeValue::Dictionary(dict))
    }
}

/// Get a string value from a dictionary
fn get_string<'a>(dict: &'a [(Vec<u8>, BencodeValue)], key: &[u8]) -> Option<&'a [u8]> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            BencodeValue::ByteString(bytes) => Some(bytes.as_slice()),
            _ => None,
        })
}

/// Get an integer value from a dictionary
fn get_integer(dict: &[(Vec<u8>, BencodeValue)], key: &[u8]) -> Option<i64> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            BencodeValue::Integer(n) => Some(*n),
            _ => None,
        })
}

/// Get a list from a dictionary
fn get_list<'a>(dict: &'a [(Vec<u8>, BencodeValue)], key: &[u8]) -> Option<&'a [BencodeValue]> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            BencodeValue::List(list) => Some(list.as_slice()),
            _ => None,
        })
}

/// Get a dictionary from a dictionary
fn get_dict<'a>(
    dict: &'a [(Vec<u8>, BencodeValue)],
    key: &[u8],
) -> Option<&'a [(Vec<u8>, BencodeValue)]> {
    dict.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            BencodeValue::Dictionary(d) => Some(d.as_slice()),
            _ => None,
        })
}

/// Convert bytes to a string (handles UTF-8)
fn bytes_to_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parse file info from a file dictionary
fn parse_file_info(file_dict: &[(Vec<u8>, BencodeValue)]) -> Result<TorrentFile, BencodeError> {
    let length =
        get_integer(file_dict, b"length").ok_or(BencodeError::MissingField("length"))? as u64;

    let path = get_list(file_dict, b"path")
        .ok_or(BencodeError::MissingField("path"))?
        .iter()
        .filter_map(|v| match v {
            BencodeValue::ByteString(bytes) => Some(bytes_to_string(bytes)),
            _ => None,
        })
        .collect();

    Ok(TorrentFile { path, length })
}

/// Parse the info dictionary
fn parse_info_dict(info_dict: &[(Vec<u8>, BencodeValue)]) -> Result<TorrentInfo, BencodeError> {
    let name = get_string(info_dict, b"name")
        .map(bytes_to_string)
        .ok_or(BencodeError::MissingField("name"))?;

    let piece_length = get_integer(info_dict, b"piece length")
        .ok_or(BencodeError::MissingField("piece length"))? as u64;

    let pieces_bytes =
        get_string(info_dict, b"pieces").ok_or(BencodeError::MissingField("pieces"))?;

    if pieces_bytes.len() % 20 != 0 {
        return Err(BencodeError::InvalidPiecesLength);
    }

    let pieces: Vec<[u8; 20]> = pieces_bytes
        .chunks(20)
        .map(|chunk| {
            let mut arr = [0u8; 20];
            arr.copy_from_slice(chunk);
            arr
        })
        .collect();

    // Parse files
    let files = if let Some(files_list) = get_list(info_dict, b"files") {
        // Multi-file mode
        let mut parsed_files = Vec::new();
        for file_value in files_list {
            if let BencodeValue::Dictionary(file_dict) = file_value {
                parsed_files.push(parse_file_info(file_dict)?);
            }
        }
        parsed_files
    } else {
        // Single-file mode
        let length =
            get_integer(info_dict, b"length").ok_or(BencodeError::MissingField("length"))? as u64;
        vec![TorrentFile {
            path: vec![name.clone()],
            length,
        }]
    };

    let total_length = files.iter().try_fold(0u64, |sum, file| {
        if file.path.is_empty()
            || file.path.iter().any(|part| {
                part.is_empty()
                    || matches!(part.as_str(), "." | "..")
                    || part.contains(['/', '\\', ':', '\0'])
            })
        {
            return Err(BencodeError::InvalidPath);
        }
        if file.length > i64::MAX as u64 {
            return Err(BencodeError::InvalidInteger);
        }
        sum.checked_add(file.length)
            .ok_or(BencodeError::InvalidInteger)
    })?;
    if piece_length == 0
        || piece_length > i64::MAX as u64
        || total_length.div_ceil(piece_length) != pieces.len() as u64
    {
        return Err(BencodeError::InvalidPiecesLength);
    }

    Ok(TorrentInfo {
        piece_length,
        pieces,
        files,
        total_length,
    })
}

/// Parse a .torrent file
pub fn parse_torrent_file<P: AsRef<Path>>(path: P) -> Result<Torrent> {
    let mut file = File::open(path)?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;

    parse_torrent(&data)
}

/// Parse torrent data from bytes
pub fn parse_torrent(data: &[u8]) -> Result<Torrent> {
    let mut parser = BencodeParser::new(data);
    let root = parser.parse().map_err(|e| anyhow!("{}", e))?;

    let dict = match root {
        BencodeValue::Dictionary(d) => d,
        _ => return Err(anyhow!("Root must be a dictionary")),
    };

    // Parse info dictionary first
    let info_dict =
        get_dict(&dict, b"info").ok_or_else(|| anyhow!(BencodeError::MissingField("info")))?;

    let info = parse_info_dict(info_dict)?;

    Ok(Torrent {
        info,
        info_hash: parser.info_hash.ok_or(BencodeError::InvalidInfo)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_inconsistent_piece_metadata() {
        for (length, piece) in [(1, 0), (1, -1), (-1, 1), (2, 1)] {
            let data = format!(
                "d4:infod4:name1:x6:lengthi{length}e12:piece lengthi{piece}e6:pieces20:01234567890123456789ee"
            );
            assert!(parse_torrent(data.as_bytes()).is_err());
        }
        let data =
            b"d4:infod4:name1:x6:lengthi1e12:piece lengthi1e6:pieces20:01234567890123456789ee";
        assert!(parse_torrent(data).is_ok());
    }

    #[test]
    fn test_parse_integer() {
        let data = b"i42e";
        let mut parser = BencodeParser::new(data);
        let result = parser.parse().unwrap();
        assert!(matches!(result, BencodeValue::Integer(42)));
    }

    #[test]
    fn test_parse_negative_integer() {
        let data = b"i-42e";
        let mut parser = BencodeParser::new(data);
        let result = parser.parse().unwrap();
        assert!(matches!(result, BencodeValue::Integer(-42)));
    }

    #[test]
    fn test_parse_string() {
        let data = b"4:test";
        let mut parser = BencodeParser::new(data);
        let result = parser.parse().unwrap();
        match result {
            BencodeValue::ByteString(bytes) => assert_eq!(bytes, b"test"),
            _ => panic!("Expected ByteString"),
        }
    }

    #[test]
    fn test_parse_list() {
        let data = b"li1ei2ei3ee";
        let mut parser = BencodeParser::new(data);
        let result = parser.parse().unwrap();
        match result {
            BencodeValue::List(list) => assert_eq!(list.len(), 3),
            _ => panic!("Expected List"),
        }
    }

    #[test]
    fn test_parse_dictionary() {
        let data = b"d3:key5:valuee";
        let mut parser = BencodeParser::new(data);
        let result = parser.parse().unwrap();
        match result {
            BencodeValue::Dictionary(dict) => {
                assert_eq!(dict.len(), 1);
                assert_eq!(dict[0].0, b"key");
            }
            _ => panic!("Expected Dictionary"),
        }
    }
}
