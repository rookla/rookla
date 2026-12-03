// Strong noise suppression for the microphone: RNNoise (a small neural
// network, compiled to WebAssembly) running in an AudioWorklet on this
// device. Plugged into LiveKit as a track processor, so LiveKit sends the
// cleaned track and restarts the processor when the device changes.

import { loadRnnoise, RnnoiseWorkletNode } from "@sapphi-red/web-noise-suppressor";
import workletUrl from "@sapphi-red/web-noise-suppressor/rnnoiseWorklet.js?url";
import wasmUrl from "@sapphi-red/web-noise-suppressor/rnnoise.wasm?url";
import simdUrl from "@sapphi-red/web-noise-suppressor/rnnoise_simd.wasm?url";
import type { AudioProcessorOptions, Track, TrackProcessor } from "livekit-client";

export const RNNOISE_NAME = "rookla-rnnoise";

let wasm: Promise<ArrayBuffer> | null = null;

function loadWasm(): Promise<ArrayBuffer> {
  if (!wasm) {
    wasm = loadRnnoise({ url: wasmUrl, simdUrl });
    wasm.catch(() => (wasm = null));
  }
  return wasm;
}

interface Graph {
  ctx: AudioContext;
  node: RnnoiseWorkletNode;
  track: MediaStreamTrack;
}

/** RNNoise works on 48 kHz audio, so it gets its own context at that rate. */
async function build(input: MediaStreamTrack): Promise<Graph> {
  const wasmBinary = await loadWasm();
  const ctx = new AudioContext({ sampleRate: 48000, latencyHint: "interactive" });
  try {
    await ctx.audioWorklet.addModule(workletUrl);
    const source = ctx.createMediaStreamSource(new MediaStream([input]));
    const node = new RnnoiseWorkletNode(ctx, { wasmBinary, maxChannels: 1 });
    const out = ctx.createMediaStreamDestination();
    source.connect(node).connect(out);
    // Not awaited: without a recent user gesture this waits for the next one.
    if (ctx.state === "suspended") void ctx.resume().catch(() => {});
    const track = out.stream.getAudioTracks()[0];
    if (!track) throw new Error("no processed track");
    return { ctx, node, track };
  } catch (err) {
    void ctx.close().catch(() => {});
    throw err;
  }
}

function teardown(graph: Graph | null) {
  if (!graph) return;
  graph.track.stop();
  graph.node.destroy();
  void graph.ctx.close().catch(() => {});
}

export function rnnoiseProcessor(): TrackProcessor<Track.Kind.Audio, AudioProcessorOptions> {
  let graph: Graph | null = null;
  const processor: TrackProcessor<Track.Kind.Audio, AudioProcessorOptions> = {
    name: RNNOISE_NAME,
    init: async (opts) => {
      teardown(graph);
      graph = await build(opts.track);
      processor.processedTrack = graph.track;
    },
    restart: async (opts) => {
      const old = graph;
      graph = await build(opts.track);
      processor.processedTrack = graph.track;
      teardown(old);
    },
    destroy: async () => {
      teardown(graph);
      graph = null;
      processor.processedTrack = undefined;
    },
  };
  return processor;
}
