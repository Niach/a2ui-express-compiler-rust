# App Express

An Exponential app (format 7) is one `.express` file: genUI Express screen
statements (`root = Page(…)`, compiled as ever) beside declarations. The
contract is the Exponential spec (`docs/spec/apps.md` Part I and
`packages/eengine/fixtures/express-*.json` in Niach/exponential), vendored
here as `vendor/exponential/express-grammar.json`: its `grammar` (EBNF),
`lowering` rules, source → IR `cases` and refused `errorCases` are what
`tests/app.rs` replays.

```express
app "rechnungen" { name: "Rechnungen", version: "1.0.0", requires: [seq] }

record Contact { name: Text, email: Text? @unique? }
record Invoice {
  number: Text? @unique?, buyer: Ref<Contact>, lines: List<Line> @max(500),
  status: enum(draft, issued, paid) = draft
}
record Line { text: Text, qty: Dec, price: Money }

fn net(i: Invoice): Money = sum(i.lines.map(l, round(l.qty * l.price, 2)))
invariant Invoice.flow: transition(draft -> issued, issued -> paid)

port seq: seq(next)

action issue(inv: Ref<Invoice>, today: Date)
  requires inv.status == draft
  uses [seq]
{
  let no = seq.next("invoice", prefix: fill("RE-{y}-", {y: year(today)}))
  set inv.number = no
  set inv.status = issued
}
ensures inv.number != null

test "issues" {
  given Invoice { id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", status: draft, lines: [] }
  run issue("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "2026-12-02")
  expect rollback "require"
}
```

## API

| | |
|---|---|
| `app::compile_app(source, &AppOptions)` | the format 7 envelope (`format`, `version: 7`, `kind: app`, `engine: 1`, `id`, `name`, `packageVersion`, `requires`, `uses`, `body`), unsigned |
| `app::decompile_app(ir, &AppOptions)` | source that re-lowers to the same IR |
| `app::grammar::GrammarContext::from_ir(ir, port_kinds)` + `app::grammar::lark(&ctx)` | a Lark grammar (llguidance) of `fn`/`invariant`/`action`/`test` code over the package |

`AppOptions`: `port_kinds` (the host profile: op param orders name
positional arguments; `seq` and `ui` (`toast`, `navigate`,
`setSurface`) are built in), `resolved` (`uses-app`
dependencies: `{id: {major, hash, actionParams}}`), `screens` (a
`Compiler` for the screen statements; without it they are refused).

## Reading rules worth knowing

- CEL is never rewritten: each expression is the source text from its
  first to its last token. It ends at an unmatched closer, a `,`, a `{`
  after an operand, the clause's stop word (`else`, `where`, `drop`,
  `uses`, …) or a line break after a complete expression; a line that
  starts with a binary operator continues it.
- `port.op(…)` is a port call only for a port name (declared, `uses-app`,
  or in the action's `uses`) when the call is the whole expression;
  `p.next(…).size()` stays CEL.
- A port call as a `for` source or a `let … = if` branch value is hoisted
  to a `port` step binding `_0`, `_1`, … (per action, source order).
- Errors carry 1-based `line`/`column`; an incomplete expression points
  just after its last token, a bad type at its start, a transition with no
  (or several) matching enum field at `transition`.

## Constrained generation

`lark` emits closed alternatives for the record kinds, each kind's fields
(`insert`, `upsert … by`, `query … orderBy`, `given`), ports and their
declared ops, op params, and `app` ports' imported actions; local names
stay free. Line breaks separate steps and declarations. Check a grammar
with llguidance:

```sh
APP_GRAMMAR_OUT=/tmp/g cargo test -p a2ui-express --test app_more grammar_names_the_package
python3 -m pip install llguidance && python3 scripts/check-app-grammar.py /tmp/g
```
