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
