//! Safe wrapper over `pw_filter` with N DSP input and N DSP output ports, or
//! with inputs only.
//!
//! pipewire-rs has no safe filter API, so this module contains all the
//! unsafe FFI for it. The filter runs a [`Chain`] in its real-time process
//! callback; chains are replaced lock-free through a [`StateSender`].

use std::ffi::{CString, c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::Arc;

use libspa_sys as spa_sys;
use oxitone_core::{
    Chain, ChannelLayout, ScopeWriter, SliceTable, StateReceiver, StateSender, handover,
};
use oxitone_dsp::denormals::enable_flush_to_zero;
use pipewire::core::CoreRc;
use pipewire::properties::properties;
use pipewire::spa::pod::{Object, Pod, Property, Value, serialize::PodSerializer};
use pipewire_sys as pw_sys;

use crate::Error;
use crate::rate::{GraphRate, RateSignal};

/// Connection state of a filter, as reported on the main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterState {
    Error,
    Unconnected,
    Connecting,
    Paused,
    Streaming,
}

impl FilterState {
    fn from_raw(state: pw_sys::pw_filter_state) -> Self {
        match state {
            pw_sys::pw_filter_state_PW_FILTER_STATE_UNCONNECTED => FilterState::Unconnected,
            pw_sys::pw_filter_state_PW_FILTER_STATE_CONNECTING => FilterState::Connecting,
            pw_sys::pw_filter_state_PW_FILTER_STATE_PAUSED => FilterState::Paused,
            pw_sys::pw_filter_state_PW_FILTER_STATE_STREAMING => FilterState::Streaming,
            _ => FilterState::Error,
        }
    }
}

/// Node properties of a filter.
pub struct FilterConfig<'a> {
    pub node_name: &'a str,
    pub description: &'a str,
    /// Only listens: it has no outputs, keeps what it is linked to running, and
    /// has one more input, the last, whose audio is ignored. A link to that one
    /// puts the filter into the same cycle as another node, and after it.
    pub is_tap: bool,
    /// Gets what leaves the chain.
    pub scope: Option<ScopeWriter>,
}

/// A connected `pw_filter` node. Must be created and dropped on the
/// PipeWire main-loop thread.
pub struct DspFilter {
    raw: NonNull<pw_sys::pw_filter>,
    layout: ChannelLayout,
    rate: Arc<GraphRate>,
    // Referenced by the C side until `pw_filter_destroy`; dropped after it.
    _rt: Box<RtData>,
    _status: Box<StatusData>,
    _hooks: [Box<spa_sys::spa_hook>; 2],
}

impl DspFilter {
    /// Creates and connects a filter whose ports follow `layout`, running
    /// `chain`. `on_state` is called on the main loop for every state change,
    /// `max_frames` is the longest cycle a port without a buffer is made up
    /// for, and `rate_changed` is raised when [`Self::observed_rate`] changes.
    pub fn new(
        core: &CoreRc,
        config: FilterConfig<'_>,
        layout: ChannelLayout,
        chain: Box<Chain>,
        max_frames: usize,
        rate_changed: RateSignal,
        on_state: impl Fn(FilterState) + 'static,
    ) -> Result<(Self, StateSender<Chain>), Error> {
        let props = properties! {
            "media.type" => "Audio",
            "media.category" => "Filter",
            "media.role" => "DSP",
            "node.name" => config.node_name,
            "node.description" => config.description,
            // Linked explicitly by OxiTone; the session manager must not.
            "node.autoconnect" => "false",
            "node.dont-reconnect" => "true",
            // The filter alone must not keep the device running: the graph
            // suspends when no application plays to the virtual sink.
            "node.passive" => if config.is_tap { "false" } else { "true" },
        };
        let name = CString::new(config.node_name).map_err(|_| Error::InvalidName)?;
        // SAFETY: `core` is a live core on this thread; ownership of `props`
        // passes to the filter.
        let raw =
            unsafe { pw_sys::pw_filter_new(core.as_raw_ptr(), name.as_ptr(), props.into_raw()) };
        let raw = NonNull::new(raw).ok_or(Error::Create("pw_filter"))?;

        let (chain_sender, updates) = handover();
        let rate = Arc::new(GraphRate::new(rate_changed));
        let rt = Box::new(RtData {
            inputs: Vec::with_capacity(layout.channels()),
            outputs: Vec::with_capacity(layout.channels()),
            chain,
            updates,
            slices: SliceTable::with_capacity(layout.channels()),
            unheard: vec![vec![0.0; max_frames]; layout.channels()],
            rate: rate.clone(),
            is_tap: config.is_tap,
            scope: config.scope,
        });
        let status = Box::new(StatusData {
            on_state: Box::new(on_state),
        });
        let mut filter = DspFilter {
            raw,
            layout,
            rate,
            _rt: rt,
            _status: status,
            _hooks: [zeroed_hook(), zeroed_hook()],
        };
        let rt_ptr: *mut RtData = &mut *filter._rt;
        let status_ptr: *mut StatusData = &mut *filter._status;

        // SAFETY: the hooks, events and data pointers outlive the filter:
        // they are owned by `filter` and dropped only after
        // `pw_filter_destroy`. State callbacks run on the main loop and
        // touch only `StatusData`; `process` runs on the data loop and
        // touches only `RtData`.
        unsafe {
            pw_sys::pw_filter_add_listener(
                raw.as_ptr(),
                &mut *filter._hooks[0],
                &STATUS_EVENTS,
                status_ptr.cast(),
            );
            pw_sys::pw_filter_add_listener(
                raw.as_ptr(),
                &mut *filter._hooks[1],
                &PROCESS_EVENTS,
                rt_ptr.cast(),
            );
        }

        for (index, position) in filter.layout.positions().iter().enumerate() {
            let name = |prefix| format!("{prefix}_{index}_{position}");
            let input = filter.add_port(
                spa_sys::SPA_DIRECTION_INPUT,
                &name("input"),
                position.as_str(),
            )?;
            let output = match config.is_tap {
                true => ptr::null_mut(),
                false => filter.add_port(
                    spa_sys::SPA_DIRECTION_OUTPUT,
                    &name("output"),
                    position.as_str(),
                )?,
            };
            // SAFETY: not connected yet, so the data loop cannot run.
            let rt = unsafe { &mut *rt_ptr };
            rt.inputs.push(input);
            rt.outputs.push(output);
        }
        if config.is_tap {
            filter.add_port(spa_sys::SPA_DIRECTION_INPUT, "clock", "MONO")?;
        }

        let latency = process_latency_pod(0)?;
        let mut params = [Pod::from_bytes(&latency)
            .ok_or(Error::Create("latency param"))?
            .as_raw_ptr()
            .cast_const()];
        // SAFETY: `raw` is live and `params` points to one valid POD for the
        // duration of the call.
        let res = unsafe {
            pw_sys::pw_filter_connect(
                raw.as_ptr(),
                pw_sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        if res < 0 {
            return Err(Error::Connect(res));
        }
        Ok((filter, chain_sender))
    }

    fn add_port(
        &self,
        direction: spa_sys::spa_direction,
        name: &str,
        channel: &str,
    ) -> Result<*mut c_void, Error> {
        let props = properties! {
            "format.dsp" => "32 bit float mono audio",
            "port.name" => name,
            "audio.channel" => channel,
        };
        // SAFETY: `raw` is live; ownership of `props` passes to the filter; no
        // extra port data or params are requested.
        let port = unsafe {
            pw_sys::pw_filter_add_port(
                self.raw.as_ptr(),
                direction,
                pw_sys::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                props.into_raw(),
                ptr::null_mut(),
                0,
            )
        };
        match port.is_null() {
            true => Err(Error::Create("filter port")),
            false => Ok(port),
        }
    }

    pub fn layout(&self) -> &ChannelLayout {
        &self.layout
    }

    /// Global id of the filter node, once the server has assigned one.
    pub fn node_id(&self) -> Option<u32> {
        // SAFETY: `raw` is live.
        let id = unsafe { pw_sys::pw_filter_get_node_id(self.raw.as_ptr()) };
        (id != pw_sys::PW_ID_ANY).then_some(id)
    }

    /// Announces a new processing latency of `frames` samples. Runs on the
    /// PipeWire main loop, where the filter lives, and never on the audio
    /// thread: the update goes through the server.
    pub fn set_latency(&self, frames: u32) -> Result<(), Error> {
        let latency = process_latency_pod(frames)?;
        let mut params = [Pod::from_bytes(&latency)
            .ok_or(Error::Create("latency param"))?
            .as_raw_ptr()
            .cast_const()];
        // SAFETY: `raw` is live and `params` points to one valid POD for the
        // duration of the call; a null port data means a filter param.
        let res = unsafe {
            pw_sys::pw_filter_update_params(
                self.raw.as_ptr(),
                ptr::null_mut(),
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        if res < 0 {
            return Err(Error::Connect(res));
        }
        Ok(())
    }

    /// Sample rate of the graph as last seen by the process callback, or
    /// `None` if it has not run yet.
    pub fn observed_rate(&self) -> Option<u32> {
        self.rate.get()
    }
}

impl Drop for DspFilter {
    fn drop(&mut self) {
        // SAFETY: called once, on the main loop. This disconnects the node
        // and synchronises with the data loop, so no callback can run
        // afterwards and the boxed data may be freed.
        unsafe { pw_sys::pw_filter_destroy(self.raw.as_ptr()) };
    }
}

fn zeroed_hook() -> Box<spa_sys::spa_hook> {
    // SAFETY: an all-zero spa_hook is its documented initial state.
    Box::new(unsafe { std::mem::zeroed() })
}

/// The node's ProcessLatency param: `frames` samples of delay, which the
/// graph adds up along the path (`jack_iodelay` and `pw-dump` show it).
fn process_latency_pod(frames: u32) -> Result<Vec<u8>, Error> {
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_ParamProcessLatency,
        id: spa_sys::SPA_PARAM_ProcessLatency,
        properties: vec![
            Property::new(
                spa_sys::SPA_PARAM_PROCESS_LATENCY_quantum,
                Value::Float(0.0),
            ),
            Property::new(
                spa_sys::SPA_PARAM_PROCESS_LATENCY_rate,
                Value::Int(i32::try_from(frames).unwrap_or(i32::MAX)),
            ),
            Property::new(spa_sys::SPA_PARAM_PROCESS_LATENCY_ns, Value::Long(0)),
        ],
    });
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object)
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|_| Error::Create("latency param"))
}

struct StatusData {
    on_state: Box<dyn Fn(FilterState)>,
}

/// Everything the process callback touches. Owned by [`DspFilter`] and
/// accessed only from the data loop while the filter is connected.
struct RtData {
    inputs: Vec<*mut c_void>,
    /// Null for a tap.
    outputs: Vec<*mut c_void>,
    chain: Box<Chain>,
    updates: StateReceiver<Chain>,
    slices: SliceTable,
    /// Stands in for the output of a port that has no buffer.
    unheard: Vec<Vec<f32>>,
    rate: Arc<GraphRate>,
    is_tap: bool,
    scope: Option<ScopeWriter>,
}

impl RtData {
    /// # Safety
    /// Must be called from the filter's process callback with the position
    /// it was given.
    unsafe fn process(&mut self, position: *const spa_sys::spa_io_position) {
        enable_flush_to_zero();
        // Take a new chain only when the replaced one can be retired, since
        // a chain that declines to crossfade hands it straight back.
        if self.updates.can_retire() {
            if let Some(next) = self.updates.try_recv() {
                let previous = std::mem::replace(&mut self.chain, next);
                let declined = self.chain.adopt(previous);
                self.updates.retire_with(|| declined);
            }
        }
        // SAFETY: PipeWire passes a valid position (or null) for this cycle.
        let Some(position) = (unsafe { position.as_ref() }) else {
            return;
        };
        let frames = position.clock.duration as u32;
        let rate = position.clock.rate.denom;
        self.rate.observe(rate);

        let mut buffers = self.slices.take();
        let mut complete = true;
        let ports = self.inputs.iter().zip(&self.outputs);
        let mut heard = self.is_tap;
        for ((&input, &output), unheard) in ports.zip(&mut self.unheard) {
            // SAFETY: port pointers come from `pw_filter_add_port` and stay
            // valid while connected; DSP buffers hold `frames` f32 samples.
            let buffer = |port: *mut c_void| match port.is_null() {
                true => ptr::null_mut(),
                false => unsafe { pw_sys::pw_filter_get_dsp_buffer(port, frames).cast::<f32>() },
            };
            let (src, dst) = (buffer(input), buffer(output));
            // A port that nothing is linked to has no buffer. The chain still
            // needs its channel, or the others would go unprocessed.
            let out = if !dst.is_null() {
                heard = true;
                // SAFETY: see above; input and output buffers never alias.
                unsafe { std::slice::from_raw_parts_mut(dst, frames as usize) }
            } else if let Some(out) = unheard.get_mut(..frames as usize) {
                out
            } else {
                complete = false;
                continue;
            };
            if src.is_null() {
                out.fill(0.0);
            } else {
                // SAFETY: as above.
                out.copy_from_slice(unsafe { std::slice::from_raw_parts(src, frames as usize) });
            }
            buffers.push(out);
        }
        // Until the control side has rebuilt the chain for a new sample rate,
        // pass audio through unchanged rather than filter at the wrong rate.
        // A tap only copies, which no rate can spoil.
        let fits = self.is_tap || self.chain.sample_rate() as u32 == rate;
        if heard && complete && fits {
            self.chain.process(&mut buffers);
        }
        if let Some(scope) = self.scope.as_ref().filter(|_| complete) {
            scope.write(&buffers);
        }
        self.slices.put_back(buffers);
        let chain = &mut self.chain;
        self.updates.retire_with(|| chain.take_finished());
    }
}

unsafe extern "C" fn on_state_changed(
    data: *mut c_void,
    _old: pw_sys::pw_filter_state,
    state: pw_sys::pw_filter_state,
    _error: *const c_char,
) {
    // SAFETY: `data` is the `StatusData` registered with this listener.
    let status = unsafe { &*data.cast::<StatusData>() };
    (status.on_state)(FilterState::from_raw(state));
}

unsafe extern "C" fn on_process(data: *mut c_void, position: *mut spa_sys::spa_io_position) {
    // SAFETY: `data` is the `RtData` registered with this listener, used
    // only by this callback while connected.
    unsafe { (*data.cast::<RtData>()).process(position) };
}

static STATUS_EVENTS: pw_sys::pw_filter_events = pw_sys::pw_filter_events {
    version: pw_sys::PW_VERSION_FILTER_EVENTS,
    destroy: None,
    state_changed: Some(on_state_changed),
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: None,
    drained: None,
    command: None,
};

static PROCESS_EVENTS: pw_sys::pw_filter_events = pw_sys::pw_filter_events {
    version: pw_sys::PW_VERSION_FILTER_EVENTS,
    destroy: None,
    state_changed: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
};
