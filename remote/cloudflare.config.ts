import { bindings, defineConfig, exports } from "cf/config";

export default defineConfig({
	worker: {
		name: "midterm-remote",
		compatibilityDate: "2026-11-01",
		entrypoint: "src/index.js",
		workersDev: true,
		observability: {
			enabled: false,
		},
		assets: {
			notFoundHandling: "single-page-application",
			runWorkerFirst: [
				"/ws/*",
			],
		},
		env: {
			ROOMS: bindings.durableObject({
				/**
				 * cf migrate: `ROOMS` binds to `Room`, which this Worker exports. Use `exports.Room` from `cloudflare:workers` (or `ctx.exports.Room`) instead: it's typed, and in a Preview it stays inside the Preview. Then remove `ROOMS` from `worker.env`.
				 * @see https://developers.cloudflare.com/workers/runtime-apis/context/#exports
				 */
				worker: "midterm-remote",
				exportName: "Room",
			}),
			ASSETS: bindings.assets(),
			/** Conexiones y tráfico por IP (ver «Límites» en README.md). El número del espacio es único en la cuenta. */
			CONNECTS: bindings.rateLimit({
				namespace: "75011",
				simple: { limit: 60, period: 60 },
			}),
			TRAFFIC: bindings.rateLimit({
				namespace: "75012",
				simple: { limit: 30_000, period: 60 },
			}),
		},
		exports: {
			Room: exports.durableObject({
				storage: "sqlite",
			}),
		},
	},
});
