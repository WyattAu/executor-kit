#!/usr/bin/env python3
"""wasm-hostile dependency lint for the WyattAu estate.

Scans Cargo manifests (root + crates/* + packages/*) and flags the
dependency classes that have broken wasm builds in practice:

  HIGH  loom (or generator via loom) in [dependencies] without a
        non-wasm target gate: its `generator` dep does not build on wasm
  MED   ring / openssl / aws-lc in [dependencies]: needs a provider swap
  MED   tokio with net/fs/signal/process/rt-multi-thread in an ungated
        [dependencies]: mio does not build on wasm
  MED   uuid in [dependencies] with no wasm target section: v4 lacks a
        randomness source on wasm32-unknown-unknown
  LOW   getrandom in [dependencies] with no wasm target section: needs
        wasm_js (browser) or WASI's native randomness

Usage: wasm-dep-lint.py [estate-root]     (default: ~/dev/src/github.com/WyattAu)
Exit code is 0: this is a triage report, not a gate (yet).
"""
import glob
import os
import sys
import tomllib

WASM_SECTION = 'cfg(target_family = "wasm")'


def manifests(repo):
    out = [os.path.join(repo, 'Cargo.toml')]
    out += glob.glob(os.path.join(repo, 'crates', '*', 'Cargo.toml'))
    out += glob.glob(os.path.join(repo, 'packages', '*', 'Cargo.toml'))
    return [m for m in out if os.path.exists(m)]


def wasm_section(manifest):
    try:
        with open(manifest, 'rb') as f:
            data = tomllib.load(f)
    except Exception:
        return ''
    targets = data.get('target', {})
    return '\n'.join(k for k in targets if 'wasm' in k)


def deps(manifest):
    """name -> section class: normal | dev | target (non-wasm target
    section: not applied on wasm32-unknown-unknown unless it names wasm)."""
    try:
        with open(manifest, 'rb') as f:
            data = tomllib.load(f)
    except Exception:
        return {}
    merged = {}
    for name, spec in data.get('dependencies', {}).items():
        optional = isinstance(spec, dict) and spec.get('optional', False)
        merged.setdefault(name, 'optional' if optional else 'normal')
    for name in data.get('dev-dependencies', {}):
        merged.setdefault(name, 'dev')
    for key, table in data.get('target', {}).items():
        if 'wasm' in key:
            continue  # wasm-specific sections are the fix, not the problem
        for name in table.get('dependencies', {}):
            merged.setdefault(name, 'target')
        for name in table.get('dev-dependencies', {}):
            merged.setdefault(name, 'target')
    return merged


def features_of(spec):
    if isinstance(spec, dict):
        return list(spec.get('features', []))
    return []


def main():
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser(
        '~/dev/src/github.com/WyattAu')
    counts = {'HIGH': 0, 'MED': 0, 'LOW': 0}
    flagged = {}
    for repo in sorted(glob.glob(os.path.join(root, '*'))):
        if not os.path.isdir(repo):
            continue
        name = os.path.basename(repo)
        hits = []
        for manifest in manifests(repo):
            d = deps(manifest)
            has_wasm = bool(wasm_section(manifest))
            if d.get('loom') == 'normal' or d.get('generator') == 'normal':
                hits.append(('HIGH', 'loom/generator in [dependencies] (no wasm build)'))
            elif d.get('loom') == 'optional':
                hits.append(('MED', 'optional loom (feature-gated: keep the feature native-only)'))
            elif d.get('loom') in ('dev', 'target'):
                hits.append(('LOW', 'loom outside plain [dependencies] (check the wasm cfg)'))
            for crypto in ('ring', 'openssl', 'aws-lc-rs', 'aws-lc-sys'):
                if d.get(crypto) == 'normal':
                    hits.append(('MED', f'{crypto}: provider swap needed for wasm'))
            if d.get('tokio') == 'normal':
                bad = {'net', 'fs', 'signal', 'process', 'rt-multi-thread'} & set(
                    features_of(d['tokio']))
                if bad:
                    hits.append(('MED', f"tokio features {sorted(bad)} (mio, no wasm)"))
            if d.get('uuid') == 'normal' and not has_wasm:
                hits.append(('MED', 'uuid without a wasm target section'))
            if d.get('getrandom') == 'normal' and not has_wasm:
                hits.append(('LOW', 'getrandom without a wasm target section'))
        if hits:
            flagged[name] = hits
            for sev, _ in hits:
                counts[sev] += 1
    for name, hits in list(flagged.items())[:10]:
        sev, why = hits[0]
        print(f'{name}: {sev} {why} ({len(hits)} hit(s))')
    print(f'{len(flagged)} repos flagged: {counts["HIGH"]} HIGH, '
          f'{counts["MED"]} MED, {counts["LOW"]} LOW')


if __name__ == '__main__':
    main()
