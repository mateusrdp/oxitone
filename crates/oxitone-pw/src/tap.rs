//! Listens to what the input pipeline gives to applications, for as long as the
//! application wants it (a recording that includes the input).
//!
//! The tap is a node without outputs. It is linked to the source, which keeps
//! the microphone running as any recording application does, and to the output's
//! chain. That second link puts both pipelines under one clock: PipeWire then
//! resamples whichever device does not drive the graph, so they cannot drift
//! apart. Everything here runs on the `oxitone-pw` thread.
//!
//! UNTESTED: a real microphone and a real output with clocks of their own.
//! - Done: both are linked into one graph.
//! - Known: it works with virtual devices, which share the system's clock.
//! - Unknown: whether devices glitch when they join one graph at the start and
//!   part at the end, and whether PipeWire hides the drift for hours.
//! - Left: record both for an hour on real devices and compare the ends.

use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::{Chain, ChannelLayout, PipelineKind, Processor};
use pipewire::core::CoreRc;

use crate::engine::Scheduler;
use crate::filter::{DspFilter, FilterConfig};
use crate::graph::{Graph, NodeInfo, PortDirection, match_ports};
use crate::owned::Links;
use crate::pipeline::{INITIAL_RATE, MAX_FRAMES};

const NODE_NAME: &str = "oxitone_recorder";

/// Makes the processor that is given the input's audio, for a layout.
pub type InputListener = Arc<dyn Fn(&ChannelLayout) -> Box<dyn Processor> + Send + Sync>;

pub struct Tap {
    core: CoreRc,
    scheduler: Rc<Scheduler>,
    listener: InputListener,
    is_wanted: bool,
    filter: Option<DspFilter>,
    links: Links,
}

impl Tap {
    pub fn new(core: CoreRc, scheduler: Rc<Scheduler>, listener: InputListener) -> Self {
        Tap {
            links: Links::new(core.clone(), scheduler.clone(), Rc::default()),
            core,
            scheduler,
            listener,
            is_wanted: false,
            filter: None,
        }
    }

    /// Takes effect at the next reconciliation.
    pub fn set_wanted(&mut self, is_wanted: bool) {
        self.is_wanted = is_wanted;
    }

    /// Creates, links or removes the node. `source` has the input's audio, and
    /// `chain` is the node of the output's chain.
    pub fn reconcile(&mut self, graph: &Graph, source: Option<&NodeInfo>, chain: Option<u32>) {
        self.links.forget_dead();
        let layout = source.map(|node| graph.device_layout(node.id, PipelineKind::Input));
        let layout = layout.filter(|layout| self.is_wanted && !layout.is_empty());
        let (Some(source), Some(layout), Some(chain)) = (source, layout, chain) else {
            self.retire(graph);
            return;
        };
        let is_stale = (self.filter.as_ref()).is_some_and(|filter| *filter.layout() != layout);
        if is_stale {
            self.retire(graph);
            return;
        }
        if self.filter.is_none() {
            self.create(&layout);
        }
        let Some(tap) = self.filter.as_ref().and_then(DspFilter::node_id) else {
            return;
        };
        let inputs = graph.ports(tap, PortDirection::In, false);
        let outputs = graph.ports(chain, PortDirection::Out, false);
        let (Some((clock, inputs)), Some(driver)) = (inputs.split_last(), outputs.first()) else {
            return;
        };
        if inputs.len() != layout.channels() {
            return;
        }
        let mut links = match_ports(&graph.capture_ports(source.id), inputs);
        links.push((driver.id, clock.id));
        self.links.apply(links);
    }

    /// One step towards removing the node: unlink it, then destroy it once the
    /// registry shows no links on it any more.
    fn retire(&mut self, graph: &Graph) {
        if !self.links.is_empty() {
            self.links.clear();
            return;
        }
        let id = self.filter.as_ref().and_then(DspFilter::node_id);
        if id.is_some_and(|id| graph.node_has_links(id)) {
            return;
        }
        if self.filter.take().is_some() {
            // For a stale one, whose successor is to be created.
            self.scheduler.request();
        }
    }

    fn create(&mut self, layout: &ChannelLayout) {
        let processor = (self.listener)(layout);
        let rate = f64::from(INITIAL_RATE);
        let chain = Box::new(Chain::new(
            rate,
            MAX_FRAMES,
            layout.clone(),
            vec![processor],
        ));
        let config = FilterConfig {
            node_name: NODE_NAME,
            description: "OxiTone Recorder",
            is_tap: true,
            scope: None,
        };
        let scheduler = self.scheduler.clone();
        let filter = DspFilter::new(
            &self.core,
            config,
            layout.clone(),
            chain,
            MAX_FRAMES,
            self.scheduler.rate_changed.clone(),
            move |_| scheduler.request(),
        );
        match filter {
            Ok((filter, _)) => self.filter = Some(filter),
            Err(e) => log::error!("cannot listen to the input: {e}"),
        }
    }

    /// Teardown, stage 1.
    pub fn teardown_links(&mut self) {
        self.links.clear();
    }

    /// Teardown, stage 2, after the server has processed stage 1.
    pub fn teardown_filter(&mut self) {
        self.filter = None;
    }
}
