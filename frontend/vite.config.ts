import { defineConfig } from "vite";

// 原生 TypeScript 前端，不引入框架插件（如 @vitejs/plugin-react）。
export default defineConfig({
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
  },
  // build.outDir 保持默认 dist。
});
