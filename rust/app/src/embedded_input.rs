//! Keep the existing UI protocol while servicing the Vulkan HUD between requests.
use std::{io::{self, Read}, sync::mpsc::{self, Receiver, RecvTimeoutError}, time::Duration};

pub(crate) struct IdleReader<F> {
    rx: Receiver<io::Result<Vec<u8>>>,
    pending: io::Cursor<Vec<u8>>,
    delay: Duration,
    idle: F,
}

impl<F: FnMut()> IdleReader<F> {
    pub(crate) fn stdin(delay: Duration, idle: F) -> Self {
        let (send, rx) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                let mut buffer = vec![0; 8192];
                let result = input.read(&mut buffer).map(|size| { buffer.truncate(size); buffer });
                let ended = result.as_ref().map_or(true, Vec::is_empty);
                if send.send(result).is_err() || ended { break; }
            }
        });
        Self::new(rx, delay, idle)
    }

    fn new(rx: Receiver<io::Result<Vec<u8>>>, delay: Duration, idle: F) -> Self {
        Self { rx, pending: io::Cursor::new(Vec::new()), delay, idle }
    }
}

impl<F: FnMut()> Read for IdleReader<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        loop {
            let n = self.pending.read(buf)?;
            if n > 0 { return Ok(n); }
            match self.rx.recv_timeout(self.delay) {
                Ok(Ok(bytes)) if bytes.is_empty() => return Ok(0),
                Ok(Ok(bytes)) => self.pending = io::Cursor::new(bytes),
                Ok(Err(err)) => return Err(err),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
                Err(RecvTimeoutError::Timeout) => (self.idle)(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn services_idle_and_preserves_partial_protocol_bytes() {
        let (send, rx) = mpsc::channel();
        let mut ticks = 0;
        let mut input = IdleReader::new(rx, Duration::from_millis(1), || {
            ticks += 1;
            // Deliberately split a request; no extra bytes appear in the protocol.
            send.send(Ok(vec![1, 2])).unwrap();
            send.send(Ok(vec![3])).unwrap();
            send.send(Ok(vec![])).unwrap();
        });
        let mut out = Vec::new();
        input.read_to_end(&mut out).unwrap();
        drop(input);
        assert_eq!(ticks, 1);
        assert_eq!(out, vec![1, 2, 3]);
    }
}
