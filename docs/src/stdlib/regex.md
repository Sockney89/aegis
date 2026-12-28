# Regex

`stdlib/regex.aegis` wraps the runtime regex engine. Patterns are
byte-oriented: character classes and escapes are ASCII, and `.` matches one
byte.

| Method | Notes |
| --- | --- |
| `is_match(pattern, text)` | whether `pattern` matches anywhere in `text` |
| `find(pattern, text)` | byte offset of the first match, or `-1` |
| `find_from(pattern, text, start)` | first match at or after `start` |
| `captures(pattern, text)` | `Match` for the first match (check `matched`) |
| `captures_at(pattern, text, start)` | `Match` at or after `start` |
| `find_all(pattern, text)` | `List[Match]`, non-overlapping |
| `replace(pattern, text, with)` | replace the first match |
| `replace_all(pattern, text, with)` | replace every match |
| `split(pattern, text)` | `List[Str]` around every match |

A `Match` carries the matched text, its byte span, and the capture groups;
`matched` is false (and the span `-1`) when there was no match:

```aegis
struct Match {
    pub matched: Bool,
    pub text: Str,
    pub start: Int,
    pub end: Int,
    pub groups: List[Str],
}
```

`groups[i]` is capture group `i + 1` as a substring view; a group that did not
participate in the match is `""`.

## Pattern syntax

- Literals, and `.` for any byte
- Character classes `[a-z]`, `[^0-9]`, with escapes inside
- Anchors `^` / `$`
- Alternation `a|b`
- Groups `(...)` (capturing) and `(?:...)` (non-capturing)
- Quantifiers `*`, `+`, `?`, `{n}`, `{n,}`, `{n,m}`, with a trailing `?` for a
  lazy match
- Escapes `\d \w \s` and their negations `\D \W \S`; any other escaped
  character is a literal (`\.`, `\+`, `\\`)

A pattern that backtracks pathologically fails closed: the engine has a step
budget per starting position and reports no match instead of hanging.

## Examples

```aegis
let r = Regex {}
println(str(r.is_match("a*b", "aaab")))          // true
println(str(r.is_match("[a-z]+", "abc")))        // true
println(str(r.is_match("^abc$", "abc")))         // true
println(str(r.is_match("cat|dog", "hotdog")))    // true

let m = r.captures("(\\d+)-(\\d+)", "order 12-34")
if m.matched {
    println(m.text)        // 12-34
    println(m.groups[1])   // 34
}

println(r.replace_all("\\d+", "a1b22", "#"))     // a#b#
println(str(r.split(",\\s*", "a, b,c").length())) // 3
```

Braces in patterns are string escapes in Aegis source: write `"a\{2,3\}"` for
the repetition `a{2,3}`.
