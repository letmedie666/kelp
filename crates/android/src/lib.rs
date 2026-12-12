//! JNI bridge for the Android app (class app.kelp.client.Core).
use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::JNIEnv;
use std::sync::Mutex;
use tokio::sync::oneshot;

static STOP: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Blocks until the engine stops. Returns "" on a normal stop, otherwise the error.
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_run(mut env: JNIEnv, _: JClass, config: JString, fd: jint) -> jstring {
    if fd < 0 {
        return jstr(&mut env, "tun: no fd");
    }
    // SAFETY: Kotlin detached this fd from its ParcelFileDescriptor and never uses it again: it is ours.
    // Held to the end of this call and closed on every path (the engine works on a duplicate), so a
    // run that fails early never leaves the VPN up with nobody reading it: the phone would be offline
    // until VPN is switched off by hand.
    let tun = unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) };
    let text: String = match env.get_string(&config) {
        Ok(s) => s.into(),
        Err(e) => return jstr(&mut env, &format!("config: {e}")),
    };
    let mut cfg = match kelp_core::config::parse(&text) {
        Ok(c) => c,
        Err(e) => return jstr(&mut env, &format!("config: {e}")),
    };
    for ib in cfg.inbounds.iter_mut().filter(|i| i.kind == "tun") {
        ib.fd = Some(fd);
        ib.auto_route = false;
    }
    kelp_core::logger::init(&cfg.log_level);
    // a previous run may have been dropped mid-way: start clean
    kelp_core::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
    kelp_core::stats::reset();
    let (tx, rx) = oneshot::channel();
    *STOP.lock().unwrap() = Some(tx);
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return jstr(&mut env, &format!("runtime: {e}")),
    };
    let r = rt.block_on(async {
        tokio::select! {
            r = kelp_core::engine::run(cfg) => r,
            _ = rx => Ok(()),
        }
    });
    // A stuck system DNS lookup (a blocking thread) must not hold up the stop; the tasks, and with
    // them the device and the engine's copy of the fd, are dropped right here.
    rt.shutdown_timeout(std::time::Duration::from_millis(500));
    drop(tun); // the last copy: the VPN interface goes away
    STOP.lock().unwrap().take();
    match r {
        Ok(()) => jstr(&mut env, ""),
        Err(e) => {
            log::error!("{e}");
            jstr(&mut env, &e.to_string())
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_stop(_: JNIEnv, _: JClass) {
    if let Some(tx) = STOP.lock().unwrap().take() {
        let _ = tx.send(());
    }
}

/// Recent log lines, newest last.
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_logs(mut env: JNIEnv, _: JClass) -> jstring {
    let s = kelp_core::logger::recent().join("\n");
    jstr(&mut env, &s)
}

/// Parses a share link; returns its display name or "error: ...".
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_linkName(mut env: JNIEnv, _: JClass, link: JString) -> jstring {
    let l: String = env.get_string(&link).map(|s| s.into()).unwrap_or_default();
    let out = match kelp_core::link::parse(&l) {
        Ok(o) => {
            if o.tag.is_empty() {
                format!("{} {}:{}", o.kind, o.server, o.port)
            } else {
                o.tag
            }
        }
        Err(e) => format!("error: {e}"),
    };
    jstr(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_isUp(_: JNIEnv, _: JClass) -> jni::sys::jboolean {
    kelp_core::engine::TUN_UP.load(std::sync::atomic::Ordering::Relaxed) as jni::sys::jboolean
}

/// [uploaded bytes, downloaded bytes, connection stage 0..100, ping ms]
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_stats(env: JNIEnv, _: JClass) -> jni::sys::jlongArray {
    use kelp_core::stats::*;
    use std::sync::atomic::Ordering::Relaxed;
    let v = [UP.load(Relaxed) as i64, DOWN.load(Relaxed) as i64, STAGE.load(Relaxed) as i64, PING_MS.load(Relaxed) as i64];
    match env.new_long_array(4) {
        Ok(a) => {
            let _ = env.set_long_array_region(&a, 0, &v);
            a.into_raw()
        }
        Err(_) => std::ptr::null_mut(),
    }
}

/// URL test of a share link: delay in ms, or -1 (error text in the log).
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_urlTest(mut env: JNIEnv, _: JClass, link: JString) -> jni::sys::jlong {
    let l: String = env.get_string(&link).map(|s| s.into()).unwrap_or_default();
    let ob = match kelp_core::tools::outbound_from_link(&l) {
        Ok(o) => o,
        Err(e) => {
            log::warn!("url test: {e}");
            return -1;
        }
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return -1 };
    let r = rt.block_on(kelp_core::tools::ping_test(&ob));
    rt.shutdown_background(); // never wait for a stuck DNS lookup here
    match r {
        Ok(d) => d.as_millis() as i64,
        Err(e) => {
            log::warn!("url test: {e} ({})", kelp_core::tools::explain(&e));
            -1
        }
    }
}

/// Delay through the running tunnel in ms (-1 if not connected or failed).
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_tunnelPing(_: JNIEnv, _: JClass) -> jni::sys::jlong {
    on_engine(|ob| async move { kelp_core::tools::url_test(&ob).await.map(|d| d.as_millis() as f64) }).map(|v| v as i64).unwrap_or(-1)
}

/// Runs an async job on the engine's runtime with its "proxy" outbound, blocking this thread.
fn on_engine<F, Fut>(f: F) -> std::io::Result<f64>
where
    F: FnOnce(std::sync::Arc<dyn kelp_core::outbound::Outbound>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::io::Result<f64>> + Send + 'static,
{
    let cur = kelp_core::engine::CURRENT.lock().unwrap().clone();
    let Some((engine, handle)) = cur else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "not connected")) };
    let ob = engine.outbound("proxy")?;
    let (tx, rx) = std::sync::mpsc::channel();
    handle.spawn(async move {
        let _ = tx.send(f(ob).await);
    });
    rx.recv_timeout(std::time::Duration::from_secs(40)).unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out")))
}
