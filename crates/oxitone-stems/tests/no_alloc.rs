//! `process` must never touch the allocator: not while playing, changing
//! amounts, waking the worker, taking new settings or falling back.

mod counting;

use std::sync::mpsc::channel;
use std::time::Duration;

use counting::{Silence, calls, counted};
use oxitone_stems::{
    Engine, EngineKind, EngineSpec, Event, Model, Settings, StemRemover, StreamFormat, WINDOWS,
};

#[test]
fn process_does_not_allocate() {
    let format = StreamFormat {
        rate: 48_000,
        max_block: 1024,
        pairs: 1,
    };
    let settings = Settings {
        window: WINDOWS[0],
        ..Settings::new(EngineKind::Cuda, Model::SixStems)
    };
    let (sender, events) = channel();
    let loader = Box::new(|spec: EngineSpec| Ok(Box::new(Silence(spec.model)) as Box<dyn Engine>));
    let report = move |event| drop(sender.send(event));
    let (remover, mut processor) = StemRemover::new(format, settings, loader, report).unwrap();
    let wait = |passes: bool| loop {
        match events.recv_timeout(Duration::from_secs(60)).unwrap() {
            Event::Running(_) if !passes => break,
            Event::Pass(_) if passes => break,
            Event::Failed(error) => panic!("{error}"),
            _ => {}
        }
    };
    let (mut left, mut right) = ([0.1; 1024], [0.2; 1024]);
    let mut play = |blocks: usize| {
        counted(|| (0..blocks).for_each(|_| processor.process(&mut [&mut left, &mut right])));
    };
    wait(false);
    let mut delay = remover.delay();
    for round in 0..6 {
        // Long enough for the stems to run out.
        remover.set_amount(round, 1.0);
        play(60);
        wait(true);
        remover
            .set_settings(Settings {
                hop_s: 0.2 + 0.05 * round as f64,
                model: Model::ALL[round / 2 % 2],
                ..settings
            })
            .unwrap();
        wait(false);
        play(20);
        assert_ne!(remover.delay(), delay, "the new settings were taken");
        delay = remover.delay();
    }
    assert!(remover.late_hops() > 0, "the fallback was used");
    assert_eq!(calls(), 0);
}
