use clap::Parser;
#[derive(Parser)]
#[command(version=sgpu::VERSION,about="One-shot Slurm allocation matrix; no compute-node requests")]
struct Args {
    #[command(flatten)]
    options: sgpu::quickview::Options,
}
fn main() {
    if let Err(error) = Args::parse().options.run() {
        eprintln!("chkgpu: {error}");
        std::process::exit(1);
    }
}
