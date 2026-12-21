//! Latency reporting: the control side knows a change before the audio
//! thread takes it, the chain sums its plugins, and an impulse arrives
//! exactly as late as reported.

use std::sync::Arc;

use oxitone_core::controller::ChainController;
use oxitone_core::groups::ALL;
use oxitone_core::plugins::{LatencyProbe, LatencyProbeSettings, register_test_plugins};
use oxitone_core::{ChannelLayout, Meters, PipelineKind, Profile, Registry};

const BLOCK: usize = 256;

fn registry() -> Arc<Registry> {
    let mut registry = Registry::builtin();
    register_test_plugins(&mut registry);
    Arc::new(registry)
}

fn probe_profile(registry: &Registry, frames: usize) -> Profile {
    let mut profile = Profile::flat();
    profile
        .set_group_settings(
            registry,
            LatencyProbe::INFO.id,
            ALL,
            Box::new(LatencyProbeSettings { frames }),
        )
        .unwrap();
    profile
        .set_bypassed(registry, LatencyProbe::INFO.id, false)
        .unwrap();
    profile
}

/// Sends an impulse through `chain` and returns the frame it comes out at.
fn impulse_delay(chain: &mut oxitone_core::Chain, channels: usize) -> Option<usize> {
    let mut found = None;
    for block in 0..8 {
        let mut data = vec![vec![0.0f32; BLOCK]; channels];
        if block == 0 {
            data.iter_mut().for_each(|d| d[0] = 1.0);
        }
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        chain.process(&mut slices);
        if let Some(i) = data[0].iter().position(|&s| s == 1.0) {
            found = Some(block * BLOCK + i);
        }
    }
    found
}

#[test]
fn the_chain_reports_what_an_impulse_experiences() {
    let registry = registry();
    let layout = ChannelLayout::parse("FL,FR");
    for frames in [0, 1, 100, 300, 1000] {
        let profile = probe_profile(&registry, frames);
        let mut controller = ChainController::new(
            registry.clone(),
            PipelineKind::Output,
            Meters::new(registry.len()),
            profile,
        );
        let mut chain = controller.build(48_000.0, 1024, &layout);
        assert_eq!(chain.latency(), frames);
        assert_eq!(controller.latency(), frames);
        // The EQs are bypassed or flat, so the impulse passes at full level.
        assert_eq!(impulse_delay(&mut chain, 2), Some(frames), "{frames}");
    }
}

#[test]
fn changes_are_known_to_the_control_side_before_the_audio_thread_takes_them() {
    let registry = registry();
    let layout = ChannelLayout::parse("FL,FR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        probe_profile(&registry, 64),
    );
    let mut chain = controller.build(48_000.0, 1024, &layout);
    assert!(
        controller
            .set_profile(probe_profile(&registry, 200))
            .is_none()
    );
    assert_eq!(controller.latency(), 200);
    assert_eq!(chain.latency(), 64, "the processor has not run yet");
    let mut data = vec![vec![0.0f32; BLOCK]; 2];
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
    chain.process(&mut slices);
    assert_eq!(chain.latency(), 200);

    // Bypassing removes it.
    let mut bypassed = probe_profile(&registry, 200);
    bypassed
        .set_bypassed(&registry, LatencyProbe::INFO.id, true)
        .unwrap();
    assert!(controller.set_profile(bypassed).is_none());
    assert_eq!(controller.latency(), 0);
}

#[test]
fn a_reordered_chain_reports_its_own_latency_while_it_fades_in() {
    let registry = registry();
    let layout = ChannelLayout::parse("FL,FR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        probe_profile(&registry, 300),
    );
    let first = controller.build(48_000.0, 1024, &layout);
    let mut moved = probe_profile(&registry, 300);
    let last = controller
        .profile()
        .chain_order(&registry, PipelineKind::Output)
        .len()
        - 1;
    moved.move_plugin(&registry, PipelineKind::Output, last, 0);
    let mut next = controller.set_profile(moved).expect("the order changed");
    assert!(next.adopt(first).is_none());
    assert_eq!(next.latency(), 300);
    assert_eq!(controller.latency(), 300);
}
