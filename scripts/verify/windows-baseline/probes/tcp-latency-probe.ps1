[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading.Tasks;

public static class TcpProbe {
    public static string Run(int count) {
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        int port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var serverTask = Task.Run(() => {
            var srv = listener.AcceptTcpClient();
            try {
                var s = srv.GetStream();
                var buf = new byte[64];
                while (true) {
                    int n = s.Read(buf, 0, 64);
                    if (n <= 0) break;
                    s.Write(buf, 0, n);
                    s.Flush();
                }
            } finally {
                srv.Close();
            }
        });
        var sb = new StringBuilder();
        var client = new TcpClient();
        try {
            client.Connect(IPAddress.Loopback, port);
            var cs = client.GetStream();
            var buf2 = new byte[64];
            foreach (bool nd in new bool[] { false, true }) {
                client.NoDelay = nd;
                var sw = Stopwatch.StartNew();
                for (int i = 0; i < count; i++) {
                    cs.Write(buf2, 0, 64);
                    cs.Flush();
                    int r = 0;
                    while (r < 64) r += cs.Read(buf2, r, 64 - r);
                }
                sw.Stop();
                sb.AppendLine(string.Format("nodelay={0} total_ms={1:F2} per_roundtrip_ms={2:F2}", nd, sw.Elapsed.TotalMilliseconds, sw.Elapsed.TotalMilliseconds / count));
            }
        } finally {
            client.Close();
            listener.Stop();
        }
        serverTask.Wait(2000);
        return sb.ToString();
    }
}
"@
[TcpProbe]::Run(20)
