# Autonomous Player & Self-Playtesting: The Vision

**Date:** December 25, 2026

This document captures the **spirit and north star** behind teaching Unhaunter to be played — and playtested — autonomously. It intentionally omits implementation details so we can return here whenever we are knee-deep in code and check whether we are still building the right thing.

---

## 1. Why We Need This: Ending the Human QA Bottleneck

Solo multiplayer game development usually stalls on verification exhaustion, not on coding. Every change demands spinning up servers, connecting multiple clients, walking into dark houses, reproducing subtle audio or authority bugs, and spending scarce playtest nights with friends — only to burn that human goodwill uncovering broken plumbing.

Meanwhile, an AI engineering partner can work overnight, reason across logs, inspect visuals, and listen to audio — **provided it isn't blind, deaf, and locked outside the running game.**

The core shift in how we build Unhaunter:

- **The Human is the Creative Director, not the QA department.** Human time is reserved for taste, tension, pacing, and pinpointing when something *feels* off — never for discovering that a button sound vanished on dedicated servers or that rejoining resets an item.
- **The AI must play what it builds.** Before a change asks for human attention, the agent should have already played through the real game stack — in multiplayer — and seen and heard that it works.

---

## 2. What "Playing the Game" Means (and What It Refuses to Be)

### No Unit-Test Bloat
When asked for "better testing," the default failure mode is burying the repository under 10× more lines of synthetic unit tests full of mocked worlds, impossible edge cases, and tautologies. Those tests calcify internals while completely missing the real seams where multiplayer games break. Keep unit tests small and strictly for pure math or isolated logic; real confidence comes from **playing the actual game**.

### Fair Senses, Real Hands — No Cheating
A harness that teleports players, reads hidden ghost state to steer decisions, or bypasses the real UI, input, and network paths is lying to itself.

- **Fair perception:** The player-AI perceives only what a real human sitting at that client could perceive — what is visible in the dark, what tools read in hand, what is on the HUD, and what comes out of the speakers. *(Omniscient "oracle" inspection belongs strictly after a run to grade results or diagnose a failure, never to play.)*
- **Real eyes and ears:** Liminal atmosphere, lighting, and muffled spatial audio are half of Unhaunter's soul — and half of its bugs. Autonomous playtesting must be able to **see** real rendered frames and **hear** the actual final speaker audio mix (both by listening to exported clips and by inspecting frequency spectrograms), alongside deliberate time control in local runs (pausing or advancing for a bounded window to observe cleanly).

---

## 3. The Two-Mind Player: Fast Instincts, Slow Strategic Mind

A naive LLM loop ("look at frame → think → press key every few seconds") fails twice over: a multi-second pause gets you killed in a real-time horror game, and hundreds of LLM calls per mission blow through token budgets immediately.

### The Hard Cadence Target: ~2 Minutes (p50) Between LLM Wakeups
In live or autonomous play, the expensive reasoning model should only need to check in at a **p50 of roughly 2 minutes** (only a handful of strategic turns across an entire mission), waking early only for major turning points.

That constraint shapes everything:

1. **The deterministic Rust player ("program-AI") must be genuinely smart — and built to grow.**
   It cannot be a dumb puppet waiting to be micromanaged room-by-room. We will start small and naive to prove the loop, **but its bones must support growing into a deeply competent autonomous ghost hunter** in pure, compiled, verifiable Rust: equipping loadouts, navigating multi-floor houses, managing light and sanity, surviving hunts and miasma, methodically gathering evidence, and operating for minutes at a time at zero token cost.
2. **The LLM is the high-level strategist, critic, and partner.**
   When it wakes up, it sets broad intent, audits key moments (screenshots, audio captures, investigation notes), notices emergent weirdness that rigid `if`-trees never think to assert against, and adapts the plan.

---

## 4. Three Payoffs from One Foundation

Building this two-layer player unlocks three things along the exact same spectrum, without maintaining separate test frameworks:

1. **Zero-Token End-to-End & Soak Testing:** The deterministic Rust player alone can run multiple clients against a dedicated server through dozens of back-to-back missions — catching regressions, desyncs, reconnect bugs, and 80-minute session leaks for zero LLM quota.
2. **Autonomous AI Playtesting:** An LLM directing the Rust player and inspecting real visuals and speaker audio verifies new features and multiplayer fixes end-to-end before David ever launches the binary.
3. **The Horizon — Playing Co-op Together:** One day, David and the AI join the same server and run a mission together as teammates. Because the fast Rust layer handles minutes of competent moment-to-moment play on its own while the LLM steers at a human strategic cadence, playing a mission together actually becomes practical, responsive, and cheap.

---

## 5. Guardrails to Keep Us Honest

- **Multiplayer-first, one unified path:** Single-player and multiplayer should converge on the same client↔server reality so there is only one game path to build and test.
- **Rust over throwaway scripts:** Keep the player and harness in compiled Rust inside the workspace so the type system verifies it alongside the game.
- **Isolate experiments, start small, earn complexity:** Prototype on a dedicated branch so bold experiments never put the main development line at risk if an approach needs to be scrapped and rethought.
- **Respect the last 5%:** Autonomous playtesting exists to shoulder 95% of functional, multiplayer, audio, and visual sanity verification — freeing human eyes and ears for the 5% no machine can truly judge: 60fps motion feel, dread, and fun.
