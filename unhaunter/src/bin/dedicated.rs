use bevy_replicon::prelude::ProtocolHash;
use clap::Parser;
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

    #[clap(long, default_value_t = 5000)]
    host: u16,

    #[clap(long)]
    procman_channel: Option<String>,

    #[clap(long)]
    hub_url: Option<String>,

    #[clap(long)]
    bind: Vec<String>,

    #[clap(long)]
    installation_id_file: Option<String>,

    #[clap(long)]
    agent_port: Option<u16>,

    #[clap(short, long, action = clap::ArgAction::Count)]
    verbose: u8,

    #[clap(long, action)]
    print_version: bool,

    #[clap(long, action)]
    print_protocol_hash: bool,
}

fn main() {
    let args = Args::parse();

    let bind_addresses = args.bind.clone();

    let net_mode = unhaunter::app_args::CliNetMode::PeerHost {
        port: args.host,
        bind_addresses,
    };

    if args.print_version {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if args.print_protocol_hash {
        let mut app = unhaunter::app::app_build(AppArgs {
            verbose: args.verbose,
            mute: true,
            low_graphics: false,
            max_fps: None,
            include_draft_maps: args.draft_maps,
            experimental_gear: args.experimental_gear,
            free_agency_gear: args.free_agency_gear,
            net_mode,
            installation_id_file: args.installation_id_file,
            dedicated: true,
            embedded: false,
            procman_channel: args.procman_channel,
            hub_url: args.hub_url,
            agent_port: None,
            agent_audio_capture: false,
            headless_client: false,
            map_path: None,
            render_preview: None,
        });

        app.finish();
        app.cleanup();

        let protocol_hash = serde_json::to_string(app.world().resource::<ProtocolHash>())
            .expect("Error serializing protocol hash");

        println!("{}", protocol_hash);
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Err(e) = unassetidx_updater::update_assetidx_files() {
            eprintln!("Failed to update assetidx files: {}", e);
        }
    }

    println!(
        "Starting Unhaunter Dedicated Server on port {}...",
        args.host
    );

    unhaunter::app::app_run(AppArgs {
        verbose: args.verbose,
        mute: true,
        low_graphics: false,
        max_fps: None,
        include_draft_maps: args.draft_maps,
        experimental_gear: args.experimental_gear,
        free_agency_gear: args.free_agency_gear,
        net_mode,
        installation_id_file: args.installation_id_file,
        dedicated: true,
        embedded: false,
        procman_channel: args.procman_channel,
        hub_url: args.hub_url,
        agent_port: args.agent_port,
        agent_audio_capture: false,
        headless_client: false,
        map_path: None,
        render_preview: None,
    });
}
