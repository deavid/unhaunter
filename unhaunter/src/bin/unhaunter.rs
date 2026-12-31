use clap::Parser;
use std::str::FromStr;
use undifficulty_core::difficulty::Difficulty;
use unhaunter::app_args::AppArgs;

#[derive(Parser, Debug)]
#[clap(author, version, about, long_about = None)]
struct Args {
    #[clap(long, action)]
    draft_maps: bool,

    #[clap(long, action)]
    experimental_gear: bool,

    #[clap(long, action)]
    free_agency_gear: bool,

    #[clap(long)]
    peer_host: Option<u16>,

    #[clap(long)]
    bind: Vec<String>,

    #[clap(long)]
    join: Option<String>,

    #[clap(long)]
    map: Option<String>,

    #[clap(long)]
    difficulty: Option<String>,

    #[clap(long)]
    installation_id_file: Option<String>,

    #[clap(short, long, action = clap::ArgAction::Count)]
    verbose: u8,

    #[clap(long, action)]
    mute: bool,

    #[clap(long, action)]
    low_graphics: bool,

    /// Frame-rate cap for the main loop (default 60). 0 disables the cap.
    #[clap(long)]
    max_fps: Option<f32>,

    #[clap(long)]
    hub_url: Option<String>,

    #[clap(long)]
    agent_port: Option<u16>,

    #[clap(long, action)]
    agent_audio_capture: bool,

    #[clap(long, action)]
    headless_client: bool,

    #[clap(long)]
    render_preview: Option<String>,
}

fn main() {
    let args = Args::parse();

    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Err(e) = unassetidx_updater::update_assetidx_files() {
            eprintln!("Failed to update assetidx files: {}", e);
        }
    }

    let net_mode = if let Some(port) = args.peer_host {
        let bind_addresses = args.bind.clone();
        unhaunter::app_args::CliNetMode::PeerHost {
            port,
            bind_addresses,
        }
    } else if let Some(address) = args.join {
        unhaunter::app_args::CliNetMode::Join {
            address,
            ticket: None,
        }
    } else {
        unhaunter::app_args::CliNetMode::Solo
    };

    if let Some(diff_str) = args
        .difficulty
        .as_ref()
        .filter(|s| Difficulty::from_str(s).is_err())
    {
        eprintln!("ERROR: Invalid difficulty: {}", diff_str);
        let valid: Vec<String> = Difficulty::all().map(|d| d.to_string()).collect();
        eprintln!("Valid difficulties: \n  {}", valid.join("\n  "));
        std::process::exit(1);
    }
    // ------------------

    if args.render_preview.is_some() && args.map.is_none() {
        eprintln!("ERROR: --render-preview requires --map <MAP_PATH>");
        std::process::exit(1);
    }

    unhaunter::wasm::app_run(AppArgs {
        verbose: args.verbose,
        mute: args.mute,
        low_graphics: args.low_graphics,
        max_fps: args.max_fps,
        include_draft_maps: args.draft_maps,
        experimental_gear: args.experimental_gear,
        free_agency_gear: args.free_agency_gear,
        net_mode,
        installation_id_file: args.installation_id_file,
        dedicated: false,
        embedded: false,
        procman_channel: None,
        hub_url: args.hub_url,
        agent_port: args.agent_port,
        agent_audio_capture: args.agent_audio_capture,
        headless_client: args.headless_client,
        map_path: args.map,
        render_preview: args.render_preview,
    });
}
