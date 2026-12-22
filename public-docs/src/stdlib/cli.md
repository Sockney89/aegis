# CLI argument parsing

`Cli` (stdlib/cli.aegis) parses `argc()`/`arg()` into flags, options and
positionals.

```aegis
struct Cli {}

impl Cli {
    fn raw(self) -> List[Str]
    fn has_flag(self, name: Str) -> Bool
    fn get_option(self, name: Str) -> Str
    fn positionals(self) -> List[Str]
    fn usage(self, program: Str, desc: Str) -> Str
}
```

```aegis
let cli = Cli {}
if cli.has_flag("verbose") {
    println("verbose mode")
}
let output = cli.get_option("output")
let files = cli.positionals()
```

`has_flag("verbose")` recognizes `verbose`, `--verbose`, and `-verbose`.
`get_option("output")` recognizes `--output value`, `-output value`, and
`--output=value`; it returns `""` when the option is absent or has no following
value. `positionals()` returns arguments that do not begin with `-`.

`usage` only builds a short usage string; it does not print it or validate a
complete command-line schema.

## Example

```aegis
let cli = Cli {}
if cli.has_flag("verbose") {
    println("verbose mode")
}
let output = cli.get_option("output")
let files = cli.positionals()
println(cli.usage("myapp", "process files"))
```
## Declarative framework (`CliSpec` / `CliArgs`)

For anything beyond ad-hoc scanning, declare a spec once and let the parser
validate it. `CliSpec` is the spec, `CliArgs` the parsed result.

| Spec method | Notes |
| --- | --- |
| `app.init(name, about)` | start a spec (call right after `CliSpec {}`) |
| `app.flag(name, short, help)` | boolean flag (`--name` / `-short`) |
| `app.option(name, short, help, kind)` | value option; kind `"str"`, `"int"` or `"float"` |
| `app.required_option(name, short, help, kind)` | value option that must be present |
| `app.required(name)` | required positional |
| `app.positional(name)` | optional positional |
| `app.command(name, help)` | subcommand name |
| `app.parse(argv)` | `Result[CliArgs, Str]` from an explicit argv list |
| `app.parse_env()` | same, from `argc()`/`arg()` |
| `app.help()` | usage, options and commands as one text |
| `app.pad(s, width)` | left-pad helper used by `help` |

| Result method | Notes |
| --- | --- |
| `args.flag(name)` | `Bool` |
| `args.str(name)` | `Str` (`""` when absent) |
| `args.int(name)` | `Option[Int]` (validated while parsing) |
| `args.float(name)` | `Option[Float]` |
| `args.pos(i)` | i-th positional (`""` out of range) |
| `args.pos_count()` | number of positionals |
| `args.command()` | selected subcommand (`""` when none) |
| `args.rest()` | arguments after the subcommand |
| `args.want_help()` | `-h`/`--help` was passed |

The parser accepts `--name value`, `--name=value`, `-n value`, `-n=value`,
clustered short flags (`-vq`), and `--` to end option parsing. The first
positional matching a declared command selects it; everything after goes to
`args.rest()` for that command's own parser. `-h`/`--help` short-circuits
validation. Errors are precise: unknown option, missing value, wrong type,
missing required option or argument, unexpected argument.

```aegis
let mut app = CliSpec {}
app.init("mytool", "does things")
app.flag("verbose", "v", "more output")
app.option("port", "p", "listen port", "int")
app.required("input")
match app.parse_env() {
    ok(a) => {
        let port = a.int("port")
        println(a.pos(0))
    }
    err(m) => {
        println(app.help())
        println("error: " + m)
    }
}
```

### Version, aliases, subcommand specs

| Method | Notes |
| --- | --- |
| `app.version(v)` | adds `-V`/`--version`; read it with `args.want_version()` |
| `app.epilogue(text)` | footer under the help text |
| `app.alias(command, alt)` | alternate name for a command |
| `app.cmd_command(parent, name, help)` | nested command (path becomes `"parent name"`) |
| `app.cmd_flag(path, name, short, help)` | flag on a command |
| `app.cmd_option(path, name, short, help, kind)` | typed option on a command |
| `app.cmd_required_option(path, name, short, help, kind)` | required option on a command |
| `app.cmd_required(path, name)` | required positional on a command |
| `app.cmd_positional(path, name)` | optional positional on a command |
| `app.command_help(path)` | usage/options/children of one command |

Values merge flat across the command path: a `--port` declared on `serve` is
read with `args.int("port")` no matter which level declared it. A command
with no `cmd_*` declarations keeps the old behavior - its arguments are
forwarded through `args.rest()`.

### Fallbacks and completions

| Method | Notes |
| --- | --- |
| `app.default_value(name, value)` | used when the option is absent from argv |
| `app.env_prefix(prefix)` | else fall back to `<PREFIX><UPPER_NAME>` env vars |
| `app.completions(shell)` | script for `bash`, `zsh`, `fish` or `powershell` |

Precedence is argv, then env, then default. `args.all(name)` returns every
occurrence of an option and `args.count(name)` counts them (repeated `-v -v`).

### Help polish and response files

| Method | Notes |
| --- | --- |
| `app.group(name)` | following options go under this help section (`""` ends it) |
| `app.color(enabled)` | ANSI styling in help (pass the terminal check from the caller) |
| `app.response_files()` | expand `@file` arguments (one argument per line, `#` comments, nested files up to depth 8) |

Long options may be abbreviated to a unique prefix (`--verb` for `--verbose`);
an ambiguous prefix is an error listing nothing but the fact, and an exact
name always wins.
