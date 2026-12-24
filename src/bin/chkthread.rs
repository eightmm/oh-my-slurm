use clap::Parser;
#[derive(Parser)]
#[command(version=sgpu::VERSION,about="CPU threads reserved by each user on each node; no compute-node requests")]
struct Args {
    #[arg(
        long,
        value_enum,
        default_value = "auto",
        help = "Color output; auto respects NO_COLOR and TERM=dumb"
    )]
    color: sgpu::quickview::ColorMode,
}
fn main() {
    let args = Args::parse();
    if let Err(error) = sgpu::quickview::run(args.color, sgpu::quickview::View::Cpu) {
        eprintln!("chkthread: {error}");
        std::process::exit(1);
    }
}
