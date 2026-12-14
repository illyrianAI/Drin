//! Nonblocking, capped native data reads. No UI-thread worker or document access.
use super::*;
use std::{io::Read, path::PathBuf};

const MAX_CONCURRENT_OFFERS: usize = 4;
const OFFER_TIMEOUT_SECS: u64 = 5;

fn check_concurrent_limit(incoming_len: usize) -> Result<(), &'static str> {
    if incoming_len >= MAX_CONCURRENT_OFFERS {
        return Err("Too many simultaneous file drops; retry shortly");
    }
    Ok(())
}

fn read_offer_step(
    reader: &mut impl Read,
    bytes: &mut Vec<u8>,
    elapsed_secs: u64,
) -> Option<Result<Vec<PathBuf>, &'static str>> {
    let mut chunk = [0; 8192];
    loop {
        if elapsed_secs >= OFFER_TIMEOUT_SECS {
            return Some(Err("File drop timed out"));
        }
        match reader.read(&mut chunk) {
            Ok(0) => return Some(crate::uri::decode(bytes)),
            Ok(n) => {
                if bytes.len().saturating_add(n) > crate::MAX_BYTES {
                    return Some(Err("Dropped file list exceeds 1 MiB"));
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return None,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Some(Err("Could not receive dropped files")),
        }
    }
}

impl State {
    pub(super) fn receive_offer(&mut self, offer: &WlDataOffer, key: u64) -> Result<(), &'static str> {
        check_concurrent_limit(self.incoming.len())?;
        let (read, write) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(|_| "Could not receive dropped files")?;
        rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK).map_err(|_| "Could not receive dropped files")?;
        offer.receive(URI.into(), std::os::fd::AsFd::as_fd(&write));
        self.incoming.push(Incoming {
            file: File::from(read),
            bytes: Vec::new(),
            offer: offer.clone(),
            key,
            start: Instant::now(),
        });
        Ok(())
    }

    pub(super) fn read_offers(&mut self) {
        let mut i = 0;
        while i < self.incoming.len() {
            let read = &mut self.incoming[i];
            let result = read_offer_step(&mut read.file, &mut read.bytes, read.start.elapsed().as_secs());
            if let Some(result) = result {
                let read = self.incoming.swap_remove(i);
                if result.is_ok() && read.offer.version() >= 3 {
                    read.offer.finish();
                }
                self.events.push(match result {
                    Ok(paths) => Event::Files(read.key, paths),
                    Err(e) => Event::Error(read.key, e.into()),
                });
            } else {
                i += 1;
            }
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        self.offer.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    struct ScriptedReader {
        steps: Vec<io::Result<Vec<u8>>>,
        idx: usize,
    }

    impl Read for ScriptedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(step) = self.steps.get_mut(self.idx) else {
                return Ok(0);
            };
            self.idx += 1;
            match step {
                Ok(data) => {
                    let n = data.len().min(buf.len());
                    buf[..n].copy_from_slice(&data[..n]);
                    Ok(n)
                }
                Err(e) => Err(io::Error::new(e.kind(), "scripted error")),
            }
        }
    }

    #[test]
    fn concurrent_drop_cap_allows_four_and_rejects_fifth() {
        for n in 0..4 {
            assert!(check_concurrent_limit(n).is_ok(), "count {n} should be accepted");
        }
        assert!(check_concurrent_limit(4).is_err());
        assert!(check_concurrent_limit(10).is_err());
    }

    #[test]
    fn streaming_reader_enforces_max_bytes_timeout_and_nonblocking_resume() {
        // Streaming overflow > MAX_BYTES aborts immediately without waiting for EOF.
        let mut overflow = Cursor::new(vec![b' '; crate::MAX_BYTES + 1]);
        let mut buf = Vec::new();
        assert_eq!(read_offer_step(&mut overflow, &mut buf, 0), Some(Err("Dropped file list exceeds 1 MiB")));

        // Exact MAX_BYTES completes cleanly on EOF.
        let mut exact_payload = b"file:///tmp/ok.txt\n#".to_vec();
        exact_payload.resize(crate::MAX_BYTES, b'a');
        let mut exact = Cursor::new(exact_payload);
        let mut buf = Vec::new();
        assert_eq!(read_offer_step(&mut exact, &mut buf, 0), Some(Ok(vec![PathBuf::from("/tmp/ok.txt")])));

        // Timeout >= 5s rejects immediately.
        let mut slow = Cursor::new(b"file:///tmp/late.txt\n");
        let mut buf = Vec::new();
        assert_eq!(read_offer_step(&mut slow, &mut buf, 5), Some(Err("File drop timed out")));

        // Interrupted retries and WouldBlock yields None while preserving partial bytes until EOF.
        let mut reader = ScriptedReader {
            steps: vec![
                Err(io::Error::from(io::ErrorKind::Interrupted)),
                Ok(b"file:///tmp/".to_vec()),
                Err(io::Error::from(io::ErrorKind::WouldBlock)),
                Ok(b"chunked.txt\n".to_vec()),
            ],
            idx: 0,
        };
        let mut buf = Vec::new();
        assert_eq!(read_offer_step(&mut reader, &mut buf, 0), None);
        assert_eq!(buf, b"file:///tmp/");
        assert_eq!(read_offer_step(&mut reader, &mut buf, 0), Some(Ok(vec![PathBuf::from("/tmp/chunked.txt")])));
    }
}
