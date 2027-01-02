/** esbuild copies the file beside the bundle and gives its URL. */
declare module '*.wasm' {
  const url: string;
  export default url;
}
