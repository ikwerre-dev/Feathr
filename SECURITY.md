# Security Policy

## Supported versions

Feathr is pre-1.0. Security fixes land on `main` and in the latest release.

## Reporting a vulnerability

**Please do not report security issues in public issues or pull requests.**

Use GitHub's private reporting:
**Security → Report a vulnerability** on
<https://github.com/ikwerre-dev/Feathr/security>.

Include what you found, how to reproduce it, and the impact you expect. We aim
to acknowledge reports within 72 hours and to agree on a disclosure timeline
with you.

## Deployment guidance

Feathr fetches URLs on behalf of whoever calls it. Treat it like any
server-side fetcher:

- **Keep `feathr serve` on localhost** (the default, `127.0.0.1:7070`). If you
  expose it, put it behind authentication and an egress firewall, otherwise
  anyone who can reach it can make requests from your network (SSRF),
  including to cloud metadata endpoints and internal services.
- The API intentionally sends **no CORS headers**, so web pages you visit
  cannot drive a local Feathr server from your browser. Do not add a
  permissive CORS layer.
- Built-in limits: http/https only, request timeout, redirect limit, 10 MiB
  body cap (enforced after decompression too), 1000 URLs per batch, bounded
  plan cache, 128 subresources per screenshot. Lower them for untrusted
  workloads.
- Page JavaScript runs in a QuickJS sandbox with no file system or process
  access, a 64 MiB heap limit, a stack limit, a 3 s wall-clock budget that
  interrupts runaway loops, and at most 64 network loads per page. Scripts
  can make GET requests to any http(s) URL through `fetch`/XHR, so the
  network guidance above applies to them too.
