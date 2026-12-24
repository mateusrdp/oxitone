//! The objects OxiTone creates on the server, and how often it tries again
//! when the server refuses one.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use pipewire::core::CoreRc;
use pipewire::link::Link;
use pipewire::properties::properties;
use pipewire::proxy::{ProxyListener, ProxyT};

use crate::engine::Scheduler;

/// Failures in a row after which a refused object is tried again only when
/// the graph changes. Without a limit, a lasting refusal would repeat at the
/// speed the server answers.
const MAX_FAILURES: u32 = 5;

/// Counts how often in a row the server refused an object of a pipeline.
#[derive(Default)]
pub struct Retries(Cell<u32>);

impl Retries {
    fn succeeded(&self) {
        self.0.set(0);
    }

    /// Records a failure; returns whether to try again at once.
    fn failed(&self) -> bool {
        let failures = self.0.get().saturating_add(1);
        self.0.set(failures);
        if failures == MAX_FAILURES {
            log::error!("giving up until the graph changes");
        }
        failures < MAX_FAILURES
    }
}

/// A proxy for an object OxiTone created, with its server-side id once
/// bound and a flag set if the server removed it or creation failed.
///
/// Dropping it destroys the server-side object: `pw_proxy_destroy` sends
/// `core.destroy` itself. Destroying it any other way as well (registry or
/// `Core::destroy_object`) destroys it twice, which PipeWire 1.0.5 answers
/// with "unknown resource" errors and, racing with link teardown,
/// intermittent heap corruption in the daemon.
pub struct Owned<P> {
    // Also kept alive for the listener, which is attached to it.
    pub proxy: P,
    pub global_id: Rc<Cell<Option<u32>>>,
    pub dead: Rc<Cell<bool>>,
    _listener: ProxyListener,
}

impl<P: ProxyT> Owned<P> {
    pub fn new(proxy: P, scheduler: &Rc<Scheduler>, retries: &Rc<Retries>) -> Self {
        let global_id = Rc::new(Cell::new(None));
        let dead = Rc::new(Cell::new(false));
        let listener = {
            let (id, dead_bound, dead_error) = (global_id.clone(), dead.clone(), dead.clone());
            let (s1, s2, s3) = (scheduler.clone(), scheduler.clone(), scheduler.clone());
            let (created, failed) = (retries.clone(), retries.clone());
            proxy
                .upcast_ref()
                .add_listener_local()
                .bound(move |gid| {
                    id.set(Some(gid));
                    created.succeeded();
                    s1.request();
                })
                .removed(move || {
                    // A refused object is reported as removed as well; its
                    // error has already decided whether to try again.
                    if !dead_bound.replace(true) {
                        s2.request();
                    }
                })
                .error(move |_, res, message| {
                    log::warn!("object creation failed ({res}): {message}");
                    dead_error.set(true);
                    if failed.failed() {
                        s3.request();
                    }
                })
                .register()
        };
        Owned {
            proxy,
            global_id,
            dead,
            _listener: listener,
        }
    }
}

/// The links between ports that a part of the graph needs.
pub struct Links {
    core: CoreRc,
    scheduler: Rc<Scheduler>,
    retries: Rc<Retries>,
    /// By output and input port.
    links: HashMap<(u32, u32), Owned<Link>>,
}

impl Links {
    pub fn new(core: CoreRc, scheduler: Rc<Scheduler>, retries: Rc<Retries>) -> Self {
        Links {
            core,
            scheduler,
            retries,
            links: HashMap::new(),
        }
    }

    /// Forgets those that the server removed.
    pub fn forget_dead(&mut self) {
        self.links.retain(|_, link| !link.dead.get());
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }

    pub fn clear(&mut self) {
        self.links.clear();
    }

    /// Creates and removes links until there are exactly the `desired` ones.
    pub fn apply(&mut self, desired: Vec<(u32, u32)>) {
        self.links.retain(|pair, _| desired.contains(pair));
        for (output, input) in desired {
            if self.links.contains_key(&(output, input)) {
                continue;
            }
            let props = properties! {
                "link.output.port" => output.to_string(),
                "link.input.port" => input.to_string(),
                "object.linger" => "false",
            };
            match self.core.create_object::<Link>("link-factory", &props) {
                Ok(link) => {
                    let link = Owned::new(link, &self.scheduler, &self.retries);
                    self.links.insert((output, input), link);
                }
                Err(e) => log::error!("cannot link {output} → {input}: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lasting_refusal_is_not_repeated_without_end() {
        let retries = Retries::default();
        let tries = (0..100).filter(|_| retries.failed()).count();
        assert_eq!(tries as u32, MAX_FAILURES - 1);
        retries.succeeded();
        assert!(retries.failed());
    }
}
