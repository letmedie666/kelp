//! JNI bridge for the Android app (class app.kelp.client.Core).
use jni::objects::{GlobalRef, JByteArray, JClass, JStaticMethodID, JString, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::{jboolean, jlong, jlongArray, jstring};
use jni::{JNIEnv, JavaVM};
use kelp_core::router::Network;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

static STOP: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn rstr(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|s| s.into()).unwrap_or_default()
}

/// What the engine asks the app for, from its own threads.
struct Callbacks {
    vm: JavaVM,
    class: GlobalRef,
    allowed: JStaticMethodID,
    open: JStaticMethodID,
}

impl Callbacks {
    fn new(env: &mut JNIEnv, class: &JClass) -> jni::errors::Result<Self> {
        Ok(Callbacks {
            vm: env.get_java_vm()?,
            class: env.new_global_ref(class)?,
            // looked up here: a thread made by the engine would not find the app's classes
            allowed: env.get_static_method_id(class, "allowed", "(Z[BI[BI)Z")?,
            open: env.get_static_method_id(class, "openTun", "()I")?,
        })
    }

    fn class(&self) -> &JClass<'static> {
        self.class.as_obj().into()
    }

    /// Whether the app behind a connection is in the VPN. The app itself says "yes" when the system
    /// cannot tell; so does this when the question cannot even be asked.
    fn allowed(&self, net: Network, src: SocketAddr, dst: SocketAddr) -> bool {
        fn bytes<'a>(env: &mut JNIEnv<'a>, ip: IpAddr) -> jni::errors::Result<JByteArray<'a>> {
            match ip {
                IpAddr::V4(v) => env.byte_array_from_slice(&v.octets()),
                IpAddr::V6(v) => env.byte_array_from_slice(&v.octets()),
            }
        }
        let ask = || -> jni::errors::Result<bool> {
            let mut env = self.vm.attach_current_thread_permanently()?;
            // the thread never returns to Java, so its references are freed here
            env.with_local_frame(8, |env| {
                let (s, d) = (bytes(env, src.ip())?, bytes(env, dst.ip())?);
                let args = [
                    JValue::Bool((net == Network::Tcp) as jboolean).as_jni(),
                    JValue::Object(&s).as_jni(),
                    JValue::Int(src.port() as i32).as_jni(),
                    JValue::Object(&d).as_jni(),
                    JValue::Int(dst.port() as i32).as_jni(),
                ];
                // SAFETY: the method was looked up with this signature in this class.
                unsafe { env.call_static_method_unchecked(self.class(), self.allowed, ReturnType::Primitive(Primitive::Boolean), &args) }?.z()
            })
        };
        ask().unwrap_or_else(|e| {
            log::warn!("owner check: {e}");
            true
        })
    }

    fn open(&self) -> io::Result<i32> {
        let ask = || -> jni::errors::Result<i32> {
            let mut env = self.vm.attach_current_thread_permanently()?;
            // SAFETY: the method was looked up with this signature in this class.
            unsafe { env.call_static_method_unchecked(self.class(), self.open, ReturnType::Primitive(Primitive::Int), &[]) }?.i()
        };
        match ask() {
            Ok(fd) if fd >= 0 => Ok(fd),
            Ok(_) => Err(io::Error::other("[permission] the system did not open the VPN interface")),
            Err(e) => Err(io::Error::other(format!("[permission] {e}"))),
        }
    }
}

/// Blocks until the engine stops. Returns "" on a normal stop, otherwise the error.
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_run(mut env: JNIEnv, class: JClass, config: JString) -> jstring {
    let text = rstr(&mut env, &config);
    let cfg = match kelp_core::config::parse(&text) {
        Ok(c) => c,
        Err(e) => return jstr(&mut env, &format!("config: {e}")),
    };
    let calls = match Callbacks::new(&mut env, &class) {
        Ok(c) => Arc::new(c),
        Err(e) => return jstr(&mut env, &format!("jni: {e}")),
    };
    kelp_core::logger::init(&cfg.log_level);
    // a previous run may have been dropped mid-way: start clean
    kelp_core::engine::TUN_UP.store(false, Relaxed);
    kelp_core::stats::reset();
    let (tx, rx) = oneshot::channel();
    *STOP.lock().unwrap() = Some(tx);
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return jstr(&mut env, &format!("runtime: {e}")),
    };
    let (c1, c2) = (calls.clone(), calls);
    kelp_core::owner::set_check(Some(Arc::new(move |net, src, dst| c1.allowed(net, src, dst))));
    kelp_core::inbound::tun::set_opener(Some(Arc::new(move || c2.open())));
    let r = rt.block_on(async {
        tokio::select! {
            r = kelp_core::engine::run(cfg) => r,
            _ = rx => Ok(()),
        }
    });
    // A stuck system DNS lookup (a blocking thread) must not hold up the stop; the tasks, and with
    // them the device, are dropped right here, and the VPN interface goes away.
    rt.shutdown_timeout(Duration::from_millis(500));
    kelp_core::owner::set_check(None);
    kelp_core::inbound::tun::set_opener(None);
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

/// The phone moved to another network; `dns` are its servers, comma separated.
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_networkChanged(mut env: JNIEnv, _: JClass, dns: JString) {
    let dns = rstr(&mut env, &dns).split(',').filter_map(|s| s.trim().parse().ok()).collect();
    kelp_core::net::changed(dns);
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
    let l = rstr(&mut env, &link);
    let out = match kelp_core::link::parse(&l) {
        Ok(o) if o.tag.trim().is_empty() => format!("{}:{}", o.server, o.port),
        Ok(o) => o.tag,
        Err(e) => format!("error: {e}"),
    };
    jstr(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_isUp(_: JNIEnv, _: JClass) -> jboolean {
    kelp_core::engine::TUN_UP.load(Relaxed) as jboolean
}

/// [uploaded bytes, downloaded bytes, connection stage 0..100, ping ms]
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_stats(env: JNIEnv, _: JClass) -> jlongArray {
    use kelp_core::stats::*;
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
pub extern "system" fn Java_app_kelp_client_Core_urlTest(mut env: JNIEnv, _: JClass, link: JString) -> jlong {
    let l = rstr(&mut env, &link);
    let ob = match kelp_core::tools::outbound_from_link(&l) {
        Ok(o) => o,
        Err(e) => {
            log::warn!("server test: {e}");
            return -1;
        }
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return -1 };
    let r = rt.block_on(kelp_core::tools::ping_test(&ob));
    rt.shutdown_background(); // never wait for a stuck DNS lookup here
    match r {
        Ok(d) => d.as_millis() as i64,
        Err(e) => {
            log::warn!("server test: {e} ({})", kelp_core::tools::explain(&e));
            -1
        }
    }
}

/// Ping of the server in use, measured like those in the list, in ms (-1 if not connected or failed).
#[no_mangle]
pub extern "system" fn Java_app_kelp_client_Core_tunnelPing(_: JNIEnv, _: JClass) -> jlong {
    let cur = kelp_core::engine::CURRENT.lock().unwrap().clone();
    let Some((engine, handle)) = cur else { return -1 };
    let Ok(ob) = engine.outbound("proxy") else { return -1 };
    let (tx, rx) = std::sync::mpsc::channel();
    handle.spawn(async move {
        let _ = tx.send(kelp_core::tools::ping_test(&ob).await);
    });
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(d)) => d.as_millis() as i64,
        _ => -1,
    }
}
