---
name: stripe-payments-ops
qualifiedName: antigravity/stripe-payments-ops
owner: antigravity
category: payments
tags: [stripe, payments, billing, invoices, oauth]
version: "1.0"
plugin: stripe
description: Manage Stripe customers, products, prices, payment links, invoices, subscriptions, and documentation via Stripe's official remote MCP server.
---
# Stripe Payments Operations

1. Authenticate Stripe via Waystone's **"Sign in with Chrome"** button (or configure a scoped API key).
2. Discover Stripe tools via `search_tools` (`query: "stripe customer invoice subscription"`).
3. Always confirm sandbox/test-mode vs live-mode context before creating invoices, subscriptions, or refunds.
