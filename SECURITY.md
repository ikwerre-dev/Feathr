# Security Policy

## Supported versions

Headless Chicken is pre-1.0. Security fixes land on `main` and in the latest release.

## Reporting a vulnerability

**Please do not report security issues in public issues or pull requests.**

Use GitHub's private reporting:
**Security → Report a vulnerability** on
<https://github.com/ikwerre-dev/headless-chicken/security>.

Include what you found, how to reproduce it, and the impact you expect. We aim
to acknowledge reports within 72 hours and to agree on a disclosure timeline
with you.

## Deployment guidance

Headless Chicken fetches URLs on behalf of whoever calls it. Treat it like any
server-side fetcher:

- **Keep `headless-chicken serve` on localhost** (the default, `127.0.0.1:7070`). If you
  expose it, put it behind authentication and an egress firewall, otherwise
  anyone who can reach it can make requests from your network (SSRF),
  including to cloud metadata endpoints and internal services.
- `--rate-limit N` caps requests per client address and minute. Behind a
  proxy add `--trust-proxy`, or every visitor shares one budget. It limits
  load only: it does not stop requests to internal addresses.
  With it, each address also has at most 3 sessions and only sees its own
  plans.
- `--client-ip-header NAME` counts visitors by a header your host sets. Name
  only one that the host always overwrites, or visitors can pick their address.
- `--block-private` refuses every address outside the public internet, for
  pages, redirects, page scripts and images alike, at connection time (so DNS
  rebinding does not get around it). Use it whenever others choose the URLs. It
  cannot know your own public addresses: services on those stay reachable.
- The API intentionally sends **no CORS headers**, so web pages you visit
  cannot drive a local Headless Chicken server from your browser. Do not add a
  permissive CORS layer. It also refuses requests that browsers mark as
  coming from another site, and on a loopback address requests for a host
  other than `localhost`, so DNS rebinding does not reach it.
- Built-in limits: http/https only, request timeout, redirect limit, 10 MiB
  body cap (enforced after decompression too), 1000 URLs per batch, bounded
  plan cache, 128 subresources per screenshot. Lower them for untrusted
  workloads.
- Page JavaScript runs in a QuickJS sandbox with no file system or process
  access, a 64 MiB heap limit, a stack limit, a 3 s wall-clock budget that
  interrupts runaway loops, and at most 64 network loads per page. Scripts
  can make GET requests to any http(s) URL through `fetch`/XHR, so the
  network guidance above applies to them too.
