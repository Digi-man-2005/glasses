"""Put an assistant's answer on screen as a card.

Any function that turns a question into a short markdown answer can drive it: a local
function, an LLM call, a database lookup. The card appears in the glasses within a few
milliseconds and disappears on its own after ``ttl_ms`` (or when you tap the ring).

    python examples/assistant_card.py "What is 17 * 24?"
"""

from __future__ import annotations

import argparse
import asyncio
import inspect
import time
from typing import Awaitable, Callable, Optional, Union

from glasses import GlassesClient

Assistant = Callable[[str], Union[str, Awaitable[str]]]


def toy_assistant(question: str) -> str:
    """Stand-in for a real assistant: answers simple arithmetic, otherwise explains itself."""
    try:
        # only digits and operators are evaluated; nothing else gets near eval
        if question and all(c in "0123456789+-*/(). x" for c in question):
            value = eval(question.replace("x", "*"), {"__builtins__": {}}, {})  # noqa: S307
            return f"**{question.strip()}** = `{value}`"
    except Exception:
        pass
    return (
        "I only do arithmetic in this demo.\n\n"
        "- plug your own function in as `assistant`\n"
        "- it can return *markdown*: **bold**, `code`, lists"
    )


async def show_answer(g: GlassesClient, question: str, assistant: Assistant = toy_assistant, *, ttl_ms: int = 15_000, card_id: Optional[str] = None) -> str:
    """Ask ``assistant`` and show its answer. Returns the card id."""
    answer = assistant(question)
    if inspect.isawaitable(answer):
        answer = await answer
    return await g.show_card(question, str(answer), ttl_ms=ttl_ms, id=card_id)


async def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("question", nargs="?", default="17 * 24")
    ap.add_argument("--port", type=int, default=47810)
    ap.add_argument("--token-file")
    ap.add_argument("--ttl-ms", type=int, default=15_000)
    args = ap.parse_args()
    async with GlassesClient(port=args.port, token_file=args.token_file) as g:
        t0 = time.perf_counter()
        card = await show_answer(g, args.question, ttl_ms=args.ttl_ms)
        print(f"card {card} shown in {(time.perf_counter() - t0) * 1000:.1f} ms (includes running the assistant)")


if __name__ == "__main__":
    asyncio.run(main())
