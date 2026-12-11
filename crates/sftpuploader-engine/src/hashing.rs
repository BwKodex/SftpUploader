//! Hashing in the same pass as the upload: an `AsyncRead` wrapper that feeds
//! every byte it hands out into SHA-256.

use std::pin::Pin;
use std::task::{Context, Poll};

use sftpuploader_core::hash::Sha256Hasher;
use tokio::io::{AsyncRead, ReadBuf};

pub(crate) struct HashingReader<R> {
    inner: R,
    hasher: Sha256Hasher,
}

impl<R> HashingReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256Hasher::new(),
        }
    }

    /// Bytes read and their lower-case hex SHA-256.
    pub(crate) fn finish(self) -> (u64, String) {
        let bytes = self.hasher.bytes();
        (bytes, self.hasher.finish_hex())
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for HashingReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        let poll = Pin::new(&mut this.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &poll {
            this.hasher.update(&buf.filled()[before..]);
        }
        poll
    }
}
