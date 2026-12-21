//! Builds RNNoise 0.2 from the vendored release sources into one static
//! library, the model embedded (`rnnoise/src/rnnoise_data.c`).

use std::env;

const SOURCES: [&str; 10] = [
    "celt_lpc.c",
    "denoise.c",
    "kiss_fft.c",
    "nnet.c",
    "nnet_default.c",
    "parse_lpcnet_weights.c",
    "pitch.c",
    "rnn.c",
    "rnnoise_data.c",
    "rnnoise_tables.c",
];

/// The x86 kernels picked at run time, each with the flags only it may use.
const X86_KERNELS: [(&str, &[&str]); 2] = [
    ("x86/nnet_sse4_1.c", &["-msse4.1"]),
    ("x86/nnet_avx2.c", &["-mavx", "-mfma", "-mavx2"]),
];

fn build() -> cc::Build {
    let mut build = cc::Build::new();
    build
        .include("rnnoise/include")
        .include("rnnoise/src")
        // Unoptimised, a frame takes longer than it lasts, so debug builds
        // could not run the filter or its tests.
        .opt_level(3)
        .flag_if_supported("-fvisibility=hidden")
        .warnings(false);
    build
}

fn main() {
    println!("cargo::rerun-if-changed=rnnoise");
    let mut library = build();
    library.files(SOURCES.map(|f| format!("rnnoise/src/{f}")));

    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if arch == "x86" || arch == "x86_64" {
        // What `configure --enable-x86-rtcd` defines.
        let rtcd = |build: &mut cc::Build| {
            build
                .define("RNN_ENABLE_X86_RTCD", None)
                .define("CPU_INFO_BY_ASM", None);
        };
        rtcd(&mut library);
        library.files(["rnnoise/src/x86/x86cpu.c", "rnnoise/src/x86/x86_dnn_map.c"]);
        for (source, flags) in X86_KERNELS {
            let mut kernel = build();
            rtcd(&mut kernel);
            for flag in flags {
                kernel.flag(flag);
            }
            kernel.file(format!("rnnoise/src/{source}"));
            library.objects(kernel.compile_intermediates());
        }
    }
    library.compile("rnnoise");
}
