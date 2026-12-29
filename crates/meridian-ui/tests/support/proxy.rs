use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

pub struct Proxy {
    pub url: String,
    open: Arc<AtomicBool>,
    links: Arc<Mutex<Vec<AbortHandle>>>,
}

impl Proxy {
    pub fn to(runtime: &tokio::runtime::Runtime, server: std::net::SocketAddr) -> Self {
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let open = Arc::new(AtomicBool::new(true));
        let links = Arc::new(Mutex::new(Vec::new()));
        let (accepting, held) = (open.clone(), links.clone());
        runtime.spawn(async move {
            loop {
                let (mut inbound, _) = listener.accept().await.unwrap();
                let mut held = held.lock().unwrap();
                if !accepting.load(Ordering::SeqCst) {
                    continue;
                }
                let link = tokio::spawn(async move {
                    let mut outbound = TcpStream::connect(server).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                });
                held.push(link.abort_handle());
            }
        });
        Self { url, open, links }
    }

    pub fn cut(&self) {
        let mut links = self.links.lock().unwrap();
        self.open.store(false, Ordering::SeqCst);
        for link in links.drain(..) {
            link.abort();
        }
    }

    pub fn restore(&self) {
        self.open.store(true, Ordering::SeqCst);
    }
}
