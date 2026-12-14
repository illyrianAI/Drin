//! Incremental document decoding. Only a bounded input block and an incomplete code point are retained.

use crate::{Buffer, BufferSink, LineEnding, TextEncoding};
use std::{
    fmt::Write,
    io::{self, Read},
};

const BLOCK: usize = 64 * 1024;

#[derive(Default)]
struct TextSink {
    buffer: BufferSink,
    pending_cr: bool,
    ending: Option<LineEnding>,
    bytes: usize,
    limit: usize,
}

impl TextSink {
    fn append(&mut self, mut text: &str) -> io::Result<()> {
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > self.limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "decoded document exceeds the memory budget"));
        }
        if text.is_empty() {
            return Ok(());
        }
        if self.pending_cr {
            if let Some(rest) = text.strip_prefix('\n') {
                self.ending.get_or_insert(LineEnding::CrLf);
                let _ = self.buffer.write_str("\n");
                text = rest;
            } else {
                let _ = self.buffer.write_str("\r");
            }
            self.pending_cr = false;
        }
        if self.ending.is_none() {
            if let Some(index) = text.find('\n') {
                self.ending = Some(if index > 0 && text.as_bytes()[index - 1] == b'\r' {
                    LineEnding::CrLf
                } else {
                    LineEnding::Lf
                });
            }
        }
        if !text.as_bytes().contains(&b'\r') {
            let _ = self.buffer.write_str(text);
            return Ok(());
        }
        if let Some(rest) = text.strip_suffix('\r') {
            self.pending_cr = true;
            text = rest;
        }
        for (index, part) in text.split("\r\n").enumerate() {
            if index != 0 {
                let _ = self.buffer.write_str("\n");
            }
            let _ = self.buffer.write_str(part);
        }
        Ok(())
    }

    fn finish(mut self) -> (Buffer, LineEnding) {
        if self.pending_cr {
            let _ = self.buffer.write_str("\r");
        }
        (self.buffer.finish(), self.ending.unwrap_or(LineEnding::PLATFORM))
    }
}

fn read_some(reader: &mut dyn Read, bytes: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(bytes) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub(crate) fn decode(reader: &mut dyn Read, limit: usize) -> io::Result<(Buffer, LineEnding, TextEncoding, bool)> {
    let mut bytes = vec![0; BLOCK + 4];
    let mut n = 0;
    let mut initial_eof = false;
    while n < 3 {
        let got = read_some(reader, &mut bytes[n..BLOCK])?;
        if got == 0 {
            initial_eof = true;
            break;
        }
        n += got;
    }
    let (encoding, bom) = match &bytes[..n] {
        [0xEF, 0xBB, 0xBF, ..] => (TextEncoding::Utf8Bom, 3),
        [0xFF, 0xFE, ..] => (TextEncoding::Utf16Le, 2),
        [0xFE, 0xFF, ..] => (TextEncoding::Utf16Be, 2),
        _ => (TextEncoding::Utf8, 0),
    };
    if bom > 0 {
        bytes.copy_within(bom..n, 0);
        n -= bom;
    }
    let mut sink = TextSink { limit, ..Default::default() };
    let mut lossy = false;
    let mut decoded = String::new();
    let mut first = n > 0;
    loop {
        let eof = if first {
            first = false;
            initial_eof
        } else {
            let got = read_some(reader, &mut bytes[n..])?;
            n += got;
            got == 0
        };
        let consumed = match encoding {
            TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
                // Back off at most 3 trailing bytes of a split multi-byte UTF-8 sequence when not at EOF
                // so `from_utf8` succeeds in one pass instead of re-validating the entire block.
                let limit_end = if !eof && n > 0 {
                    let tail = &bytes[n.saturating_sub(3)..n];
                    let mut back = 0;
                    for (idx, &b) in tail.iter().enumerate().rev() {
                        if (b & 0xC0) != 0x80 {
                            let expected = if b < 0x80 {
                                1
                            } else if b & 0xE0 == 0xC0 {
                                2
                            } else if b & 0xF0 == 0xE0 {
                                3
                            } else if b & 0xF8 == 0xF0 {
                                4
                            } else {
                                0
                            };
                            if tail.len() - idx < expected {
                                back = tail.len() - idx;
                            }
                            break;
                        }
                    }
                    n - back
                } else {
                    n
                };
                let mut start = 0;
                while start < limit_end {
                    match std::str::from_utf8(&bytes[start..limit_end]) {
                        Ok(text) => {
                            sink.append(text)?;
                            start = limit_end;
                        }
                        Err(error) => {
                            let valid = error.valid_up_to();
                            if let Ok(text) = std::str::from_utf8(&bytes[start..start + valid]) {
                                sink.append(text)?;
                            }
                            start += valid;
                            match error.error_len() {
                                Some(len) => {
                                    sink.append("�")?;
                                    lossy = true;
                                    start += len;
                                }
                                None if eof => {
                                    sink.append("�")?;
                                    lossy = true;
                                    start = n;
                                }
                                None => break,
                            }
                        }
                    }
                }
                start
            }
            TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
                let unit = if encoding == TextEncoding::Utf16Le { u16::from_le_bytes } else { u16::from_be_bytes };
                let mut end = n - n % 2;
                if !eof && end >= 2 && (0xD800..=0xDBFF).contains(&unit([bytes[end - 2], bytes[end - 1]])) {
                    end -= 2;
                }
                decoded.clear();
                for c in char::decode_utf16(bytes[..end].as_chunks::<2>().0.iter().map(|b| unit(*b))) {
                    match c {
                        Ok(c) => decoded.push(c),
                        Err(_) => {
                            decoded.push('�');
                            lossy = true;
                        }
                    }
                }
                if eof && end != n {
                    decoded.push('�');
                    lossy = true;
                    end = n;
                }
                sink.append(&decoded)?;
                end
            }
        };
        if eof {
            break;
        }
        bytes.copy_within(consumed..n, 0);
        n -= consumed;
    }
    let (buffer, ending) = sink.finish();
    Ok((buffer, ending, encoding, lossy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    struct ShortReads<'a> {
        bytes: &'a [u8],
        size: usize,
    }

    #[test]
    fn decoded_budget_is_checked_independently_of_encoded_size() {
        let bytes = TextEncoding::Utf16Le.encode("日本😀");
        assert!(Document::from_reader_limited(&mut bytes.as_slice(), None, 10).is_ok());
        assert!(Document::from_reader_limited(&mut bytes.as_slice(), None, 9).is_err());
    }
    impl Read for ShortReads<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = out.len().min(self.size).min(self.bytes.len());
            out[..n].copy_from_slice(&self.bytes[..n]);
            self.bytes = &self.bytes[n..];
            Ok(n)
        }
    }

    #[test]
    fn streaming_matches_the_existing_decoder_across_every_small_chunk_size() {
        for encoding in [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            let bytes = encoding.encode("hello\r\n日本😀\nsecond\r\nlast\r");
            for size in 1..=9 {
                let expected = Document::from_bytes(&bytes, None);
                let actual = Document::from_reader(&mut ShortReads { bytes: &bytes, size }, None).unwrap();
                assert_eq!(actual.to_text(), expected.to_text());
                assert_eq!(actual.encoding, expected.encoding);
                assert_eq!(actual.line_ending, expected.line_ending);
                assert_eq!(actual.lossy, expected.lossy);
            }
        }
    }

    #[test]
    fn truncated_encoded_text_retains_the_same_lossy_decoding() {
        for encoding in [TextEncoding::Utf8, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            let mut bytes = encoding.encode("hello😀");
            bytes.pop();
            let expected = Document::from_bytes(&bytes, None);
            let actual = Document::from_reader(&mut ShortReads { bytes: &bytes, size: 1 }, None).unwrap();
            assert_eq!(actual.to_text(), expected.to_text());
            assert_eq!(actual.lossy, expected.lossy);
        }
    }
}
