//! A line of TCP that breaks when a test wants it to.

use std::net::{IpAddr, SocketAddr};

use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Leads from an address of its own to another one. Ends when it is dropped.
pub struct Line {
    pub address: SocketAddr,
    is_cut: watch::Sender<bool>,
    listens: JoinHandle<()>,
}

impl Line {
    pub async fn new(at: IpAddr, to: SocketAddr) -> Line {
        let listener = TcpListener::bind((at, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (is_cut, seen) = watch::channel(false);
        let listens = tokio::spawn(async move {
            while let Ok((near, _)) = listener.accept().await {
                tokio::spawn(carry(near, to, seen.clone()));
            }
        });
        Line {
            address,
            is_cut,
            listens,
        }
    }

    /// Nothing gets through any more, and nobody is told: neither end hears of it.
    pub fn cut(&self) {
        self.is_cut.send_replace(true);
    }

    /// What was on it when it was cut has ended.
    pub fn mend(&self) {
        self.is_cut.send_replace(false);
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.listens.abort();
    }
}

async fn carry(mut near: TcpStream, to: SocketAddr, mut is_cut: watch::Receiver<bool>) {
    let mut far = None;
    if !*is_cut.borrow() {
        let Ok(mut there) = TcpStream::connect(to).await else {
            return;
        };
        let _ = (near.set_nodelay(true), there.set_nodelay(true));
        tokio::select! {
            _ = copy_bidirectional(&mut near, &mut there) => return,
            _ = is_cut.wait_for(|is_cut| *is_cut) => {}
        }
        far = Some(there);
    }
    // Both stay open meanwhile.
    let _ = is_cut.wait_for(|is_cut| !*is_cut).await;
    drop((near, far));
}
