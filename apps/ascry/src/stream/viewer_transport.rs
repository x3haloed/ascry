//! Keep blocking, ordered video reads off the desktop event loop.

use std::net::TcpStream;
use std::sync::Arc;
#[cfg(test)]
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
#[cfg(test)]
use std::time::Duration;

use ascry_session::{SecureChannel, SecureSender, SessionError};

pub(super) type WakeCallback = Arc<dyn Fn() + Send + Sync>;

pub(super) trait MessageSender {
    fn send(&mut self, message: &[u8]) -> Result<(), SessionError>;
}

impl MessageSender for SecureChannel<TcpStream> {
    fn send(&mut self, message: &[u8]) -> Result<(), SessionError> {
        Self::send(self, message)
    }
}

impl MessageSender for SecureSender<TcpStream> {
    fn send(&mut self, message: &[u8]) -> Result<(), SessionError> {
        Self::send(self, message)
    }
}

pub(super) struct ViewerTransport {
    pub sender: SecureSender<TcpStream>,
    frames: Option<Receiver<Result<Vec<u8>, SessionError>>>,
    reader: Option<JoinHandle<()>>,
}

impl ViewerTransport {
    #[cfg(test)]
    pub fn new(channel: SecureChannel<TcpStream>) -> Result<Self, SessionError> {
        Self::with_wake(channel, None)
    }

    pub fn with_wake(
        channel: SecureChannel<TcpStream>,
        wake: Option<WakeCallback>,
    ) -> Result<Self, SessionError> {
        let (sender, mut receiver) = channel.split()?;
        // Preserve every incremental update, with bounded memory and backpressure.
        let (deliver, frames) = mpsc::sync_channel(2);
        let reader = thread::spawn(move || {
            loop {
                let result = receiver.receive();
                let failed = result.is_err();
                let delivered = deliver.send(result).is_ok();
                if delivered {
                    if let Some(wake) = &wake {
                        wake();
                    }
                }
                if !delivered || failed {
                    break;
                }
            }
        });
        Ok(Self {
            sender,
            frames: Some(frames),
            reader: Some(reader),
        })
    }

    pub fn try_receive(&self) -> Result<Option<Vec<u8>>, SessionError> {
        match self
            .frames
            .as_ref()
            .expect("live frame receiver")
            .try_recv()
        {
            Ok(result) => result.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(SessionError::InvalidRecord("video receiver stopped"))
            }
        }
    }

    #[cfg(test)]
    pub fn receive(&self, timeout: Duration) -> Result<Option<Vec<u8>>, SessionError> {
        match self
            .frames
            .as_ref()
            .expect("live frame receiver")
            .recv_timeout(timeout)
        {
            Ok(result) => result.map(Some),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(SessionError::InvalidRecord("video receiver stopped"))
            }
        }
    }
}

impl Drop for ViewerTransport {
    fn drop(&mut self) {
        // Wake either a blocked socket read or a full delivery queue before joining.
        self.sender.shutdown();
        drop(self.frames.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascry_session::generate_identity;
    use std::net::TcpListener;

    #[test]
    fn input_reaches_peer_while_video_is_withheld() {
        let server_identity = generate_identity().unwrap();
        let client_identity = generate_identity().unwrap();
        let expected = *server_identity.public_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut channel = SecureChannel::accept(stream, &server_identity).unwrap();
            // A frame is deliberately unavailable until control arrives.
            assert_eq!(channel.receive().unwrap(), b"pointer moved");
            channel.send(b"frame after input").unwrap();
            assert_eq!(channel.receive().unwrap(), b"release and disconnect");
        });
        let channel =
            SecureChannel::connect(TcpStream::connect(address).unwrap(), &client_identity).unwrap();
        channel.require_remote(&expected).unwrap();
        let mut transport = ViewerTransport::new(channel).unwrap();
        assert!(
            transport
                .receive(Duration::from_millis(4))
                .unwrap()
                .is_none()
        );
        transport.sender.send(b"pointer moved").unwrap();
        assert_eq!(
            transport.receive(Duration::from_secs(2)).unwrap().unwrap(),
            b"frame after input"
        );
        transport.sender.send(b"release and disconnect").unwrap();
        drop(transport);
        server.join().unwrap();
    }

    #[test]
    fn closing_viewer_interrupts_a_silent_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut channel = SecureChannel::accept(stream, &generate_identity().unwrap()).unwrap();
            assert!(channel.receive().is_err());
        });
        let channel = SecureChannel::connect(
            TcpStream::connect(address).unwrap(),
            &generate_identity().unwrap(),
        )
        .unwrap();
        let transport = ViewerTransport::new(channel).unwrap();
        let start = std::time::Instant::now();
        drop(transport);
        assert!(start.elapsed() < Duration::from_secs(1));
        server.join().unwrap();
    }
}
