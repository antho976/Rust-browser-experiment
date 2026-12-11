#!/usr/bin/env python3
"""Questions of a profile: `WISP_PROFILE=out.svg` writes `out.svg.folded` beside the flame graph.

  bench/stacks.py out.svg.folded                    # the functions with the most samples
  bench/stacks.py out.svg.folded round_layout       # who calls it, and what it calls
  bench/stacks.py out.svg.folded 'collect \\[boa'    # a regular expression, on name and file
  bench/stacks.py out.svg.folded --under run_due_timers --depth 6   # the tree below a frame

Shares are of all samples. A frame's own share is the samples that ended in it.
"""
import argparse
import collections
import re


def read(path):
    stacks = []
    for line in open(path, encoding="utf-8", errors="replace"):
        stack, _, count = line.rstrip("\n").rpartition(" ")
        if stack:
            stacks.append((stack.split(";"), int(count)))
    return stacks


def table(title, counts, total, rows):
    print(f"\n{title}")
    for name, count in counts.most_common(rows):
        print(f"{count * 100 / total:6.1f}%  {name[:150]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("folded")
    parser.add_argument("frame", nargs="?", help="a regular expression: the frame to ask about")
    parser.add_argument("--under", help="a regular expression: print the tree of calls below the first such frame")
    parser.add_argument("--depth", type=int, default=5)
    parser.add_argument("--rows", type=int, default=25)
    parser.add_argument("--least", type=float, default=0.5, help="smallest share, in percent, the tree prints")
    args = parser.parse_args()
    stacks = read(args.folded)
    total = sum(count for _, count in stacks)

    if args.under:
        wanted = re.compile(args.under)
        tree = {}
        for stack, count in stacks:
            at = next((i for i, frame in enumerate(stack) if wanted.search(frame)), None)
            if at is None:
                continue
            node = tree
            for frame in stack[at:at + args.depth + 1]:
                entry = node.setdefault(frame, [0, {}])
                entry[0] += count
                node = entry[1]

        def show(node, indent):
            for frame, (count, below) in sorted(node.items(), key=lambda item: -item[1][0]):
                if count * 100 / total < args.least:
                    continue
                print(f"{count * 100 / total:6.1f}%  {'  ' * indent}{frame[:130]}")
                show(below, indent + 1)

        show(tree, 0)
        return

    if not args.frame:
        own, within = collections.Counter(), collections.Counter()
        for stack, count in stacks:
            own[stack[-1]] += count
            for frame in set(stack):
                within[frame] += count
        table(f"own ({total} samples)", own, total, args.rows)
        table("with what they call", within, total, args.rows * 2)
        return

    wanted = re.compile(args.frame)
    matched, own = 0, 0
    callers, callees, names = collections.Counter(), collections.Counter(), collections.Counter()
    for stack, count in stacks:
        hits = [i for i, frame in enumerate(stack) if wanted.search(frame)]
        if not hits:
            continue
        matched += count
        first, last = hits[0], hits[-1]
        names[stack[first]] += count
        callers[stack[first - 1] if first else "(the thread's start)"] += count
        if last == len(stack) - 1:
            own += count
        else:
            callees[stack[last + 1]] += count
    print(f"{matched * 100 / total:.1f}% of {total} samples are in or under it; {own * 100 / total:.1f}% end in it")
    table("it is", names, total, 5)
    table("called from", callers, total, args.rows)
    table("it calls", callees, total, args.rows)


if __name__ == "__main__":
    main()
