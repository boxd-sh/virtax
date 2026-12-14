"""The operations the Rust SDK offers, read from its own source: rust_surface.py SDK_SRC prints them, one a line.

An operation is a public method of a public type of the SDK (an inherent impl, not a trait's) that reaches the
API: an async fn, or a fn that answers a builder the SDK makes awaitable (sends!, or its own IntoFuture) or a
stream. Each is named Type::method, as the program's calls are recorded (the receiver's type, as the compiler
names it, without its path)."""

import re
import sys
from pathlib import Path


def strip(text):
    text = re.sub(r"//[^\n]*", "", text)
    return re.sub(r"/\*.*?\*/", "", text, flags=re.S)


def blocks(text):
    """(type, body) of every inherent impl block."""
    for found in re.finditer(r"\bimpl(?:\s*<[^{>]*>)?\s+([A-Za-z_][A-Za-z0-9_:]*)(?:<[^{]*?>)?\s*\{", text):
        head = text[found.start():found.end()]
        if " for " in head:
            continue
        depth, at = 1, found.end()
        while depth and at < len(text):
            depth += {"{": 1, "}": -1}.get(text[at], 0)
            at += 1
        yield found.group(1).split("::")[-1], text[found.end():at - 1]


def body(text, at):
    """The text of the bracketed group that opens at AT, without its brackets."""
    pairs = {"{": "}", "(": ")", "[": "]"}
    opening = text[at]
    depth, end = 1, at + 1
    while depth and end < len(text):
        if text[end] == opening:
            depth += 1
        elif text[end] == pairs[opening]:
            depth -= 1
        end += 1
    return text[at + 1:end - 1]


def macro_made(text):
    """The types the SDK's macros make awaitable: every macro whose expansion implements IntoFuture for one of its
    arguments, or calls such a macro, gives the first type of each of its invocations."""
    macros = {}
    for found in re.finditer(r"macro_rules!\s*([a-z_]+)\s*\{", text):
        macros[found.group(1)] = body(text, found.end() - 1)
    making = {name for name, expansion in macros.items() if "IntoFuture for $" in expansion}
    while True:
        more = {name for name, expansion in macros.items() if name not in making
                and any(re.search(rf"\b{made}!\s*[({{\[]\s*\$", expansion) for made in making)}
        if not more:
            break
        making |= more
    outside = text
    for expansion in macros.values():
        outside = outside.replace(expansion, "")
    made = set()
    for name in making:
        made |= set(re.findall(rf"\b{name}!\s*[({{\[]\s*([A-Z][A-Za-z0-9_]*)", outside))
    return made


def main():
    source = Path(sys.argv[1])
    texts = {path: strip(path.read_text()) for path in sorted(source.glob("*.rs"))}
    every = "\n".join(texts.values())
    awaited = set(re.findall(r"impl\s+(?:[A-Za-z_:]+::)?IntoFuture\s+for\s+([A-Za-z_][A-Za-z0-9_]*)", every))
    streams = set(re.findall(r"impl\s+(?:[A-Za-z_:]+::)?Stream\s+for\s+([A-Za-z_][A-Za-z0-9_]*)", every))
    awaited |= macro_made(every)
    public = set(re.findall(r"\bpub\s+(?:struct|enum)\s+([A-Za-z_][A-Za-z0-9_]*)", every))
    found = set()
    for text in texts.values():
        for kind, body in blocks(text):
            if kind not in public:
                continue
            depth = 0
            for line in body.splitlines():
                if depth == 0:
                    method = re.match(r"\s*pub\s+(async\s+)?fn\s+([a-z_][a-z0-9_]*)", line)
                    if method:
                        at = body.index(line)
                        signature = body[at:body.index("{", at) if "{" in body[at:] else len(body)]
                        answer = signature.split("->", 1)[1].strip() if "->" in signature else ""
                        named = re.match(r"(?:crate::)?([A-Za-z_][A-Za-z0-9_]*)", answer)
                        reaches = (method.group(1) or "impl Stream" in answer or "impl Future" in answer
                                   or (named and named.group(1) in awaited | streams))
                        if reaches:
                            found.add(f"{kind}::{method.group(2)}")
                depth += line.count("{") - line.count("}")
    print("\n".join(sorted(found)))


main()
