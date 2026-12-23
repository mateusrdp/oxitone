//! The audio thread must not allocate in chains with the plugin: not while
//! playing six channels, nor when it is switched on or off, moved, or changed.

mod counting;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use counting::{calls, counted};
use oxitone_core::{ChainController, ChannelLayout, Meters, PipelineKind, Profile, Registry};
use oxitone_stems::{
    CardCheck, EngineKind, Model, Notice, Removal, Status, StemHost, StemSettings, StemsPlugin,
};

const ID: &str = StemsPlugin::INFO.id;

#[test]
fn chains_with_the_plugin_do_not_allocate() {
    let (sender, notices) = channel();
    let sender = Mutex::new(sender);
    let host = StemHost::with_loader(
        Box::new(|spec| Ok(Box::new(counting::Silence(spec.model)))),
        Arc::new(|_| CardCheck::Tested),
        move |notice| drop(sender.lock().unwrap().send(notice)),
    );
    let mut registry = Registry::builtin();
    registry.register(StemsPlugin::new(host));
    registry.place_first(PipelineKind::Output, ID);
    let registry = Arc::new(registry);
    let mut profile = Profile::flat();
    let settings = |vocals, hop_s| StemSettings {
        window_s: 2.0,
        hop_s,
        remove: Removal {
            vocals,
            ..Removal::default()
        },
        ..StemSettings::defaults(EngineKind::Cuda, Model::SixStems)
    };
    let start = Box::new(settings(1.0, 1.0));
    profile
        .set_group_settings(&registry, ID, "all", start)
        .unwrap();
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        profile.clone(),
    );
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,SL,SR");
    let mut chain = controller.build(48_000.0, 8192, &layout);
    let mut audio = vec![vec![0.1; 1024]; 6];
    let wait = |wanted: Status| loop {
        let notice = notices.recv_timeout(Duration::from_secs(60));
        match notice.unwrap_or_else(|_| panic!("no {wanted:?}")) {
            Notice::Status(Status::Failed(error)) => panic!("{error}"),
            Notice::Status(status) if status == wanted => break,
            _ => {}
        }
    };
    for round in 0..3 {
        let hop = 0.6 + 0.1 * f64::from(round);
        let change = |step: usize, profile: &mut Profile| match step {
            0 => profile.set_bypassed(&registry, ID, false).unwrap(),
            1 | 2 => {
                let new = settings(0.5 * step as f64, if step == 1 { hop } else { 1.0 });
                profile
                    .set_group_settings(&registry, ID, "all", Box::new(new))
                    .unwrap();
            }
            3 => {
                let order = profile.chain_order(&registry, PipelineKind::Output);
                let index = registry.index_of(ID).unwrap();
                let from = order.iter().position(|i| *i == index).unwrap();
                let to = if from == 0 { 2 } else { 0 };
                profile.move_plugin(&registry, PipelineKind::Output, from, to);
            }
            _ => profile.set_bypassed(&registry, ID, true).unwrap(),
        };
        for step in 0..5 {
            change(step, &mut profile);
            let next = controller.set_profile(profile.clone());
            if step == 0 {
                wait(Status::Running);
            }
            let mut slices: Vec<&mut [f32]> = audio.iter_mut().map(|a| &mut a[..]).collect();
            let old = next.map(|next| {
                let old = std::mem::replace(&mut chain, next);
                counted(|| chain.adopt(old))
            });
            for _ in 0..200 {
                counted(|| chain.process(&mut slices));
                drop(counted(|| chain.take_finished()));
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(old);
        }
        wait(Status::Off);
    }
    assert_eq!(calls(), 0);
}
