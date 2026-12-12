//! Throughput of the biquad bank across precisions, lane widths, channel
//! counts and band counts.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oxitone_dsp::bank::{BankState, BiquadBank, Real};
use oxitone_dsp::{BiquadSpec, Coefficients, FilterKind};

const FS: f64 = 48_000.0;
const QUANTUM: usize = 1024;

fn stages(count: usize) -> Vec<Coefficients> {
    (0..count)
        .map(|i| {
            Coefficients::design(
                &BiquadSpec {
                    kind: FilterKind::Bell,
                    freq: 20.0 * 1.24f64.powi(i as i32),
                    gain_db: 3.0,
                    q: 1.4,
                },
                FS,
            )
        })
        .collect()
}

fn bench_variant<T: Real, const L: usize>(c: &mut Criterion, name: &str) {
    let mut group = c.benchmark_group(format!("bank/{name}"));
    for channels in [2usize, 8, 32] {
        for bands in [8usize, 64] {
            let per_channel = vec![stages(bands); channels];
            let mut bank = BiquadBank::<T, L>::new(Box::new(BankState::new(&per_channel)), FS);
            let mut data = vec![vec![0.1f32; QUANTUM]; channels];
            group.throughput(Throughput::Elements((QUANTUM * channels) as u64));
            group.bench_with_input(
                BenchmarkId::new(format!("{bands}bands"), channels),
                &channels,
                |b, _| {
                    let mut slices: Vec<&mut [f32]> =
                        data.iter_mut().map(|d| d.as_mut_slice()).collect();
                    oxitone_dsp::denormals::enable_flush_to_zero();
                    b.iter(|| bank.process(&mut slices));
                },
            );
        }
    }
    group.finish();
}

fn bank(c: &mut Criterion) {
    bench_variant::<f32, 8>(c, "f32x8");
    bench_variant::<f64, 4>(c, "f64x4");
    bench_variant::<f64, 8>(c, "f64x8");
}

fn graphic_solve(c: &mut Criterion) {
    let designer = oxitone_dsp::GraphicDesigner::new(FS);
    let mut settings = oxitone_dsp::GraphicSettings::default();
    for (i, g) in settings.gains_db.iter_mut().enumerate() {
        *g = (i as f64 * 0.7).sin() * 10.0;
    }
    c.bench_function("graphic/solve_32_bands", |b| {
        b.iter(|| designer.coefficients(std::hint::black_box(&settings)))
    });
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .warm_up_time(std::time::Duration::from_millis(300))
        .measurement_time(std::time::Duration::from_secs(1))
        .sample_size(20);
    targets = bank, graphic_solve
}
criterion_main!(benches);
