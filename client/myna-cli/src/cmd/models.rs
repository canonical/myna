//! `myna models`: the providers found on this machine, by neutral id.

use myna_orchestrator::backend::share::{
    Provider, ProviderDirs, diarization_providers, speech_providers, text_providers,
    voice_providers,
};
use serde_json::json;

use crate::cli::{Args, Failure, Outcome, Report, push_line};

pub(crate) const USAGE: &str = "\
myna models - list the providers discovered on this machine

USAGE:
    myna models [--provider-dir <dir>]... [--json]

Providers publish a descriptor (provider.env) with their id, role and socket.
They are searched for in the --provider-dir directories, else
$MYNA_PROVIDER_DIRS (colon-separated), else $XDG_RUNTIME_DIR/myna/providers
and /run/myna/providers. Roles: speech, text, voice, diarization.
";

#[expect(
    clippy::unused_async,
    reason = "every command shares one async signature"
)]
pub(crate) async fn run(args: &mut Args) -> Outcome {
    let dirs = args.values("--provider-dir")?;
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }
    let dirs = ProviderDirs::discover(dirs.into_iter().map(Into::into).collect());
    Ok(listing(&dirs))
}

pub(crate) fn listing(dirs: &ProviderDirs) -> Report {
    let roles: [(&str, Vec<Provider>); 4] = [
        ("speech", speech_providers(dirs)),
        ("text", text_providers(dirs)),
        ("voice", voice_providers(dirs)),
        ("diarization", diarization_providers(dirs)),
    ];
    let mut text = String::new();
    let mut models = Vec::new();
    for (role, providers) in roles {
        for provider in providers {
            let id = provider.id.as_deref().unwrap_or("(unnamed)");
            push_line(
                &mut text,
                format_args!("{role}\t{id}\t{}", provider.socket.display()),
            );
            models.push(json!({
                "id": provider.id,
                "role": role,
                "socket": provider.socket,
            }));
        }
    }
    if models.is_empty() {
        text.push_str("(no providers found)\n");
    }
    Report::new(
        text,
        json!({
            "command": "models",
            "search": dirs.dirs(),
            "models": models,
        }),
    )
}
