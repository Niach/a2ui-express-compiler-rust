#!/usr/bin/env python3
"""Checks the App Express Lark grammar with llguidance (#VAPP-314).

    APP_GRAMMAR_OUT=/tmp/g cargo test -p a2ui-express --test app_more grammar_names_the_package
    python3 -m pip install llguidance && python3 scripts/check-app-grammar.py /tmp/g

The grammar must compile in llguidance, accept the decompiled package code,
and refuse a name outside the package (an unknown kind, field or port op).
"""
import sys

import llguidance
from llguidance import LLMatcher, LLTokenizer, grammar_from

def byte_tokenizer():
    # 256 single-byte tokens + EOS: every string has exactly one tokenization.
    return LLTokenizer(llguidance.TokenizerWrapper(ByteTok()))

class ByteTok:
    eos_token_id = 256
    bos_token_id = None
    tokens = [bytes([i]) for i in range(256)] + [b"<eos>"]
    special_token_ids = [256]
    def __call__(self, s):
        return list(s if isinstance(s, bytes) else s.encode())

def accepts(tok, grammar, text):
    m = LLMatcher(tok, grammar)
    if m.is_error():
        raise SystemExit("grammar: " + m.get_error())
    ok = m.consume_tokens(list(text.encode()))
    return ok and not m.is_error() and m.is_accepting()

def main(out):
    lark = open(f"{out}/full.lark").read()
    grammar = grammar_from("lark", lark)
    err = LLMatcher.validate_grammar(grammar)
    if err:
        raise SystemExit("invalid grammar: " + str(err))
    tok = byte_tokenizer()
    code = open(f"{out}/full.express").read()
    assert accepts(tok, grammar, code), "the decompiled package code is refused:\n" + code
    for bad in [
        'action x() uses [] {\n  insert Nope { name: "a" }\n}',
        'action x() uses [] {\n  insert Contact { nope: "a" }\n}',
        'action x() uses [outbox] {\n  outbox.delete("a")\n}',
        'action x() uses [nope] {\n}',
    ]:
        assert not accepts(tok, grammar, bad), "accepted: " + bad
    print("llguidance", llguidance.__version__ if hasattr(llguidance, "__version__") else "", ": grammar ok,", len(code), "bytes accepted, 4 outsiders refused")

if __name__ == "__main__":
    main(sys.argv[1])
