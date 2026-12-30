// Only count bytes and statuses. S3 paths, signatures and bodies must stay private.
import fs from "node:fs";
import http from "node:http";
import https from "node:https";

const [port, directory] = process.argv.slice(2);
const log = fs.openSync(directory + "/access.log", "ax", 0o600);
const tls = {
  key: fs.readFileSync(directory + "/test.key"),
  cert: fs.readFileSync(directory + "/test.pem"),
};
const server = https.createServer(tls, (request, response) => {
  let sent = 0;
  let received = 0;
  const upstream = http.request({
    host: "127.0.0.1",
    port,
    path: request.url,
    method: request.method,
    headers: { ...request.headers, connection: "keep-alive" },
  }, (result) => {
    response.writeHead(result.statusCode, result.headers);
    result.on("data", (chunk) => { received += chunk.length; });
    result.on("error", () => response.destroy());
    result.pipe(response);
  });
  request.on("data", (chunk) => { sent += chunk.length; });
  request.on("aborted", () => upstream.destroy());
  upstream.on("error", () => {
    if (response.headersSent) response.destroy();
    else response.writeHead(502).end();
  });
  response.on("finish", () => {
    const counts = [request.method, response.statusCode, sent, received];
    fs.writeSync(log, counts.join(" ") + "\n");
  });
  request.pipe(upstream);
});
server.listen(0, "127.0.0.1", () => {
  fs.writeFileSync(directory + "/endpoint", "https://127.0.0.1:" + server.address().port);
});
