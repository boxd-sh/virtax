"""The blocking client, written from the asyncio one: one source, so that neither can lack what the other has.

    unasync.py FROM TO

Every module of FROM is written to TO with its tokens rewritten: `async def`, `async for` and `async with` lose
`async`, `await` goes, Awaitable[X] is X, the asyncio names of the language become the blocking ones (AsyncIterator to
Iterator, __aenter__ to __enter__), a name that starts with Async loses it (AsyncClient to Client), and the transport
of asyncio is replaced by the blocking one (virtax._io.aio to virtax._io.blocking). Nothing else changes, so a line of
the one is the same line of the other.
"""

import io
import os
import sys
import tokenize

NAMES = {
    "AsyncIterator": "Iterator",
    "AsyncIterable": "Iterable",
    "AsyncGenerator": "Generator",
    "AsyncContextManager": "ContextManager",
    "__aenter__": "__enter__",
    "__aexit__": "__exit__",
    "__aiter__": "__iter__",
    "__anext__": "__next__",
    "aclose": "close",
    "anext": "next",
    "aiter": "iter",
    "StopAsyncIteration": "StopIteration",
    "_async": "_sync",
    "aio": "blocking",
}


def renamed(name: str) -> str:
    if name in NAMES:
        return NAMES[name]
    if name.startswith("Async") and name[5:6].isupper():
        return name[5:]
    if name.startswith("_Async") and name[6:7].isupper():
        return "_" + name[6:]
    return name


def rewrite(source: str) -> str:
    tokens = list(tokenize.generate_tokens(io.StringIO(source).readline))
    out: list[tokenize.TokenInfo] = []
    skipped: set[int] = set()
    unwrapped: set[int] = set()
    for index, token in enumerate(tokens):
        if token.type == tokenize.NAME and token.string == "async":
            following = next((t for t in tokens[index + 1 :] if t.type != tokenize.NL), None)
            if following is not None and following.string in ("def", "for", "with"):
                continue
        if token.type == tokenize.NAME and token.string == "await":
            continue
        if token.type == tokenize.NAME and token.string == "Awaitable" and _opens(tokens, index):
            unwrapped.add(_closing(tokens, index + 1))
            skipped.add(index + 1)
            continue
        if index in skipped or index in unwrapped:
            continue
        if token.type == tokenize.NAME:
            token = token._replace(string=renamed(token.string))
        out.append(token)
    return untokenize(out, source)


def _opens(tokens: list[tokenize.TokenInfo], index: int) -> bool:
    return index + 1 < len(tokens) and tokens[index + 1].string == "["


def _closing(tokens: list[tokenize.TokenInfo], opening: int) -> int:
    """The index of the ] that closes the [ at OPENING: Awaitable[X] is X in the blocking client."""
    depth = 0
    for index in range(opening, len(tokens)):
        if tokens[index].string == "[":
            depth += 1
        elif tokens[index].string == "]":
            depth -= 1
            if depth == 0:
                return index
    raise SystemExit("unasync.py: an Awaitable[ is never closed")


def untokenize(tokens: list[tokenize.TokenInfo], source: str) -> str:
    """The source again with each kept token's text in its place, the dropped ones taken out with the space after."""
    lines = source.splitlines(keepends=True)
    edits: dict[int, list[tuple[int, int, str]]] = {}
    kept = {(t.start, t.end) for t in tokens}
    originals = list(tokenize.generate_tokens(io.StringIO(source).readline))
    by_place = {(t.start, t.end): t for t in tokens}
    for original in originals:
        place = (original.start, original.end)
        (row, column), (end_row, end_column) = place
        if place not in kept:
            if row != end_row:
                raise SystemExit("unasync.py: a dropped token spans lines")
            line = lines[row - 1]
            stop = end_column
            while stop < len(line) and line[stop] == " ":
                stop += 1
            edits.setdefault(row, []).append((column, stop, ""))
        elif by_place[place].string != original.string:
            if row != end_row:
                raise SystemExit("unasync.py: a renamed token spans lines")
            edits.setdefault(row, []).append((column, end_column, by_place[place].string))
    for row, changes in edits.items():
        line = lines[row - 1]
        for column, stop, text in sorted(changes, reverse=True):
            line = line[:column] + text + line[stop:]
        lines[row - 1] = line
    return "".join(lines)


HEADER = "# Written by tools/unasync.py from the asyncio module of the same name: change that one, not this.\n"


def main() -> None:
    source, target = sys.argv[1], sys.argv[2]
    for directory, _, names in os.walk(source):
        for name in sorted(names):
            if not name.endswith(".py"):
                continue
            path = os.path.join(directory, name)
            relative = os.path.relpath(path, source)
            destination = os.path.join(target, relative)
            os.makedirs(os.path.dirname(destination), exist_ok=True)
            with open(path, encoding="utf-8") as f:
                text = rewrite(f.read())
            with open(destination, "w", encoding="utf-8") as f:
                f.write(HEADER + text)


if __name__ == "__main__":
    main()
