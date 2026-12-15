//! aegis: the Aegis toolchain front-end.
//!
//! `aegis init` wires the `aegis-mcp` server into the config file of a supported
//! agentic tool (opencode, Claude Code, Cursor, VS Code, Windsurf, Codex) in the
//! current directory or the user's home. Every other invocation either maps to a
//! known subcommand (`mcp`, `daemon`, `ws`) or is forwarded verbatim to the
//! `compiler` binary shipped alongside it.

#[path = "../cliconfig.rs"]
mod cliconfig;
#[path = "../update.rs"]
mod update;
mod ui;

use cliconfig::Tool;

use std::env;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

fn main() {
    let mut args: Vec<String> = env::args().collect();
    let color = take_color_option(&mut args);
    ui::init(color.as_deref());
    let bin_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    let sub = match args.get(1).map(String::as_str) {
        None => {
            print_help();
            return;
        }
        Some(s) => s,
    };

    match sub {
        "-h" | "--help" | "help" => print_help(),
        "-V" | "--version" | "version" => {
            println!("{} {}", ui::bold("aegis"), env!("CARGO_PKG_VERSION"))
        }
        "init" => cmd_init(&args[2..], bin_dir.as_deref()),
        "new" => cmd_new(&args[2..]),
        "build" => cmd_build(&args[2..], bin_dir.as_deref()),
        "run" => cmd_run(&args[2..], bin_dir.as_deref()),
        "check" => cmd_check(&args[2..], bin_dir.as_deref()),
        "update" | "upgrade" => cmd_update(&args[2..], bin_dir.as_deref()),
        "mcp" => run_tool(resolve(bin_dir.as_deref(), "aegis-mcp"), &args[2..]),
        "daemon" => run_tool(resolve(bin_dir.as_deref(), "aegis-daemon"), &args[2..]),
        "ws" => run_tool(resolve(bin_dir.as_deref(), "aegis-ws"), &args[2..]),
        _ => run_tool(resolve(bin_dir.as_deref(), "compiler"), &args[1..]),
    }
}

fn take_color_option(args: &mut Vec<String>) -> Option<String> {
    let mut mode = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--color" {
            if i + 1 >= args.len() {
                eprintln!("error: --color needs a value (auto|always|never)");
                process::exit(2);
            }
            mode = Some(args[i + 1].clone());
            args.drain(i..=i + 1);
            continue;
        }
        if let Some(v) = args[i].strip_prefix("--color=") {
            mode = Some(v.to_string());
            args.remove(i);
            continue;
        }
        i += 1;
    }
    mode
}

fn resolve(bin_dir: Option<&Path>, name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    };
    if let Some(dir) = bin_dir {
        let candidate = dir.join(&file);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(name)
}

fn run_tool(base: PathBuf, args: &[String]) -> ! {
    match Command::new(&base).args(args).status() {
        Ok(status) => process::exit(status.code().unwrap_or(1)),
        Err(e) => {
            ui::error(&format!("failed to run {}: {}", base.display(), e));
            process::exit(127);
        }
    }
}

fn print_help() {
    println!("  {} {}", ui::bold("aegis"), ui::dim(env!("CARGO_PKG_VERSION")));
    println!("  {}", ui::dim("Aegis toolchain front-end"));
    println!();
    println!("{}", ui::heading("Usage"));
    println!("    aegis {} [options]", ui::cyan("<command>"));
    println!();
    println!("{}", ui::heading("Commands"));
    let commands = [
        ("init", "Register the MCP server with an agent host"),
        ("new", "Scaffold a new project"),
        ("build", "Build the project (reads aegis.toml)"),
        ("run", "Build and run the project"),
        ("check", "Type-check without codegen"),
        ("update", "Update the installed toolchain"),
        ("mcp", "Start the MCP stdio server"),
        ("daemon", "Start the streaming daemon"),
        ("ws", "Start the WebSocket client"),
        ("version", "Print the version"),
    ];
    for (name, desc) in commands {
        let padded = format!("{:<10}", name);
        println!("    {} {}", ui::cyan(&padded), ui::dim(desc));
    }
    println!();
    println!("{}", ui::heading("Init"));
    println!("    aegis init {} {}", ui::cyan("[--tool <name>]"), ui::cyan("[--global]"));
    println!("               {}", ui::dim("opencode | claude | cursor | vscode | windsurf | codex | all"));
    println!();
    println!("{}", ui::heading("Options"));
    println!("    {:<28}{}", ui::cyan("--color <when>"), ui::dim("auto | always | never"));
    println!("    {:<28}{}", ui::cyan("-h, --help"), ui::dim("Show this help"));
    println!("    {:<28}{}", ui::cyan("-V, --version"), ui::dim("Print the version"));
    println!();
    println!("    {}", ui::dim("Any other arguments are forwarded to the Aegis compiler."));
    println!("    {}", ui::dim("init defaults to the client detected in the current directory"));
    println!("    {}", ui::dim("(opencode if none), and merges into any existing config file."));
}

fn print_init_help() {
    println!("{}", ui::heading("Usage"));
    println!("    aegis init {}", ui::cyan("[--tool <name>] [--global] [--cc PATH] [--force]"));
    println!();
    println!("    {:<12}{}", ui::cyan("--tool"), ui::dim("opencode | claude | cursor | vscode | windsurf | codex | all"));
    println!("    {:<12}{}", ui::cyan("--global"), ui::dim("write the user-level config instead of the project one"));
    println!("    {:<12}{}", ui::cyan("--cc"), ui::dim("set AEGIS_CC (the C compiler for the final link step)"));
    println!("    {:<12}{}", ui::cyan("--force"), ui::dim("accepted for symmetry; the aegis entry is always refreshed"));
}

fn die(msg: &str) -> ! {
    ui::error(msg);
    process::exit(2);
}

fn cmd_init(args: &[String], bin_dir: Option<&Path>) {
    let mut tool_opt: Option<String> = None;
    let mut global = false;
    let mut cc_opt: Option<String> = None;
    let mut force = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tool" | "-t" => {
                i += 1;
                if i >= args.len() {
                    die("--tool needs a value");
                }
                tool_opt = Some(args[i].clone());
            }
            "--global" | "-g" => global = true,
            "--cc" => {
                i += 1;
                if i >= args.len() {
                    die("--cc needs a path");
                }
                cc_opt = Some(args[i].clone());
            }
            "--force" | "-f" => force = true,
            "-h" | "--help" => {
                print_init_help();
                return;
            }
            other => die(&format!("init: unknown option: {}", other)),
        }
        i += 1;
    }
    let _ = force;

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let mcp = discover_mcp(bin_dir).unwrap_or_else(|| {
        die("aegis-mcp not found next to aegis or on PATH; is the toolchain installed?")
    });

    let cc = resolve_cc(cc_opt);

    let tools: Vec<Tool> = match tool_opt {
        Some(t) if t.eq_ignore_ascii_case("all") => cliconfig::TOOLS.iter().map(|(_, t)| *t).collect(),
        Some(t) => match Tool::from_name(&t) {
            Some(tool) => vec![tool],
            None => die(&format!(
                "unknown tool '{}' (want opencode|claude|cursor|vscode|windsurf|codex|all)",
                t
            )),
        },
        None => match detect_client(&cwd) {
            Some(tool) => vec![tool],
            None => {
                ui::warn("no MCP client detected; defaulting to opencode (use --tool to choose)");
                vec![Tool::Opencode]
            }
        },
    };

    let home = home_dir();

    let mut wrote_any = false;
    for tool in tools {
        let path = if global {
            let rel = match tool.global_rel() {
                Some(r) => r,
                None => {
                    ui::warn(&format!("{} has no user-level config; skipping (use project scope)", tool.name()));
                    continue;
                }
            };
            match &home {
                Some(h) => h.join(rel),
                None => die("cannot find the home directory for --global"),
            }
        } else {
            cwd.join(tool.project_rel())
        };

        match cliconfig::write_config(tool, &path, &mcp, cc.as_deref()) {
            Ok(()) => {
                ui::ok(&format!(
                    "registered aegis-mcp for {} -> {}",
                    ui::bold(tool.name()),
                    ui::dim(&path.display().to_string())
                ));
                wrote_any = true;
            }
            Err(e) => ui::error(&format!("{}: {}", tool.name(), e)),
        }
    }

    if wrote_any {
        println!();
        println!("{}", ui::heading("Configured"));
        println!("    {:<10}{}", ui::dim("server"), mcp.display());
        match &cc {
            Some(cc) => println!("    {:<10}{}", ui::dim("AEGIS_CC"), cc),
            None => ui::warn("no AEGIS_CC set - set it to your clang path to build executables"),
        }
        println!("    {}", ui::dim("restart your agent host for the change to take effect."));
    }
}

fn cmd_new(args: &[String]) {
    let name = args.first().cloned().unwrap_or_else(|| "aegis-project".to_string());
    let root = PathBuf::from(&name);
    if root.exists() {
        die(&format!("directory '{}' already exists", name));
    }
    std::fs::create_dir_all(root.join("src")).unwrap_or_else(|e| die(&e.to_string()));
    let manifest = format!(
        "name = \"{}\"\nversion = \"0.1.0\"\nsources = [\"src/**/*.aegis\"]\nmain = \"App::main\"\n",
        name
    );
    std::fs::write(root.join("aegis.toml"), manifest).unwrap_or_else(|e| die(&e.to_string()));
    let main_src = "/// Application entry point.\n@module App\n\nstruct App {}\n\nimpl App {\n    fn main(self) {\n        println(\"hello from " .to_string() + &name + "\")\n    }\n}\n";
    std::fs::write(root.join("src").join("main.aegis"), main_src).unwrap_or_else(|e| die(&e.to_string()));
    std::fs::write(root.join("src").join("lib.aegis"), "// Shared helpers.\n@module Lib\n\nstruct Lib {}\n").unwrap_or_else(|e| die(&e.to_string()));
    ui::ok(&format!("created project '{}'", ui::bold(&name)));
    println!("    {} {}", ui::dim("aegis.toml"), ui::dim("src/main.aegis  src/lib.aegis"));
    println!("  {}", ui::dim(&format!("cd {} && aegis build", name)));
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) && !name.ends_with(".exe") {
        format!("{}.exe", name)
    } else {
        name.to_string()
    }
}

fn manifest_name() -> String {
    std::fs::read_to_string("aegis.toml")
        .ok()
        .and_then(|c| {
            for line in c.lines() {
                let l = line.trim();
                if l.starts_with("name") {
                    if let Some(v) = l.split('=').nth(1) {
                        return Some(v.trim().trim_matches('"').to_string());
                    }
                }
            }
            None
        })
        .unwrap_or_else(|| "aegis".to_string())
}

fn run_compiler(args: &[String], bin_dir: Option<&Path>) -> i32 {
    let compiler = resolve(bin_dir, "compiler");
    let status = Command::new(&compiler).args(args).status();
    match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => { eprintln!("aegis: failed to run compiler: {}", e); 127 }
    }
}

fn cmd_build(args: &[String], bin_dir: Option<&Path>) {
    let mut cmd_args: Vec<String> = args.to_vec();
    let has_emit = cmd_args.iter().any(|a| a.starts_with("--emit-"));
    let target_name = if !has_emit { Some(exe_name(&manifest_name())) } else { None };
    if let Some(name) = &target_name {
        cmd_args.push("--emit-exe".to_string());
        cmd_args.push(name.clone());
    }
    let spinner = ui::Spinner::start("building");
    let code = run_compiler(&cmd_args, bin_dir);
    spinner.finish();
    if code == 0 {
        if let Some(name) = &target_name {
            let abs = std::env::current_dir().unwrap_or_default().join(name);
            ui::ok(&format!("built {}", ui::bold(&abs.display().to_string())));
        }
    }
    process::exit(code);
}

fn cmd_check(args: &[String], bin_dir: Option<&Path>) {
    let mut cmd_args: Vec<String> = args.to_vec();
    cmd_args.push("--check".to_string());
    let spinner = ui::Spinner::start("checking");
    let code = run_compiler(&cmd_args, bin_dir);
    spinner.finish();
    if code == 0 {
        ui::ok("check passed");
    }
    process::exit(code);
}

fn cmd_update(args: &[String], _bin_dir: Option<&Path>) {
    let mut options = update::UpdateOptions {
        version: None,
        check: false,
        dry_run: false,
        force: false,
        base_url: env::var("AEGIS_UPDATE_BASE_URL").ok(),
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => options.check = true,
            "--dry-run" => options.dry_run = true,
            "--force" => options.force = true,
            "--version" => {
                i += 1;
                if i >= args.len() { die("update: --version needs a value"); }
                options.version = Some(args[i].clone());
            }
            "--base-url" => {
                i += 1;
                if i >= args.len() { die("update: --base-url needs a value"); }
                options.base_url = Some(args[i].clone());
            }
            "-h" | "--help" => {
                println!("{}", ui::heading("Usage"));
                println!("    aegis update {}", ui::cyan("[--check] [--dry-run] [--version VERSION] [--force]"));
                return;
            }
            other => die(&format!("update: unknown option: {}", other)),
        }
        i += 1;
    }
    let exe = env::current_exe().unwrap_or_else(|e| die(&format!("update: cannot locate executable: {}", e)));
    if let Err(e) = update::run(&exe, options) {
        die(&format!("update failed: {}", e));
    }
}

fn cmd_run(args: &[String], bin_dir: Option<&Path>) {
    let mut cmd_args: Vec<String> = args.to_vec();
    let has_emit = cmd_args.iter().any(|a| a.starts_with("--emit-"));
    let name = if !has_emit { Some(exe_name(&manifest_name())) } else { None };
    if let Some(n) = &name {
        cmd_args.push("--emit-exe".to_string());
        cmd_args.push(n.clone());
    }
    let spinner = ui::Spinner::start("building");
    let code = run_compiler(&cmd_args, bin_dir);
    spinner.finish();
    if code != 0 {
        process::exit(code);
    }
    let exe = name.unwrap_or_else(|| "aegis".to_string());
    let abs = std::env::current_dir().unwrap_or_default().join(&exe);
    if !abs.exists() {
        die(&format!("run: built executable not found: {}", abs.display()));
    }
    println!("{} {}", ui::cyan("run"), ui::dim(&abs.display().to_string()));
    // Launch with a 30s timeout, capturing output.
    let mut child = match Command::new(&abs)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => { die(&format!("run: cannot launch {}: {}", abs.display(), e)); }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(mut s) = stdout { use std::io::Read; let _ = s.read_to_string(&mut out); }
        let mut err = String::new();
        if let Some(mut s) = stderr { use std::io::Read; let _ = s.read_to_string(&mut err); }
        let status = child.wait().ok();
        let _ = tx.send((out, err, status));
    });
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok((out, err, status)) => {
            if !out.is_empty() { print!("{}", out); }
            if !err.is_empty() { eprint!("{}", err); }
            let code = status.and_then(|s| s.code()).unwrap_or(1);
            process::exit(code);
        }
        Err(_) => {
            eprintln!("aegis: run timed out after 30s");
            process::exit(124);
        }
    }
}

fn discover_mcp(bin_dir: Option<&Path>) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        "aegis-mcp.exe"
    } else {
        "aegis-mcp"
    };
    if let Some(dir) = bin_dir {
        let candidate = dir.join(file);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join(file);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_cc(explicit: Option<String>) -> Option<String> {
    if let Some(cc) = explicit {
        return Some(cc);
    }
    if let Ok(cc) = env::var("AEGIS_CC") {
        if !cc.trim().is_empty() {
            return Some(cc);
        }
    }
    if cfg!(windows) {
        let default = Path::new("C:\\LLVM\\bin\\clang.exe");
        if default.exists() {
            return Some(default.to_string_lossy().to_string());
        }
    }
    None
}

fn home_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env::var_os("USERPROFILE").map(PathBuf::from)
    } else {
        env::var_os("HOME").map(PathBuf::from)
    }
}

fn detect_client(cwd: &Path) -> Option<Tool> {
    if cwd.join("opencode.json").exists() {
        return Some(Tool::Opencode);
    }
    if cwd.join(".cursor").is_dir() {
        return Some(Tool::Cursor);
    }
    if cwd.join(".vscode").is_dir() {
        return Some(Tool::Vscode);
    }
    if cwd.join(".mcp.json").exists() {
        return Some(Tool::Claude);
    }
    if cwd.join("mcp_config.json").exists() {
        return Some(Tool::Windsurf);
    }
    if cwd.join(".codex").is_dir() {
        return Some(Tool::Codex);
    }
    if env::var_os("CLAUDE_PROJECT_DIR").is_some() {
        return Some(Tool::Claude);
    }
    None
}
