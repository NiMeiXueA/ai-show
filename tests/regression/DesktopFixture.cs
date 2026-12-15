// Test process only. Speaks the panel's stdin/stdout protocol, or simulates a slow offline CLI.
// No windows, user settings, network calls, process enumeration or child processes.
using System;
using System.IO;
using System.Threading;

class DesktopFixture {
    static int Main(string[] args) {
        string root = Environment.GetEnvironmentVariable("CC_PET_FIXTURE_DIR");
        if (String.IsNullOrEmpty(root)) return 2;
        if (args.Length > 0 && args[0] == "--check-vendor") {
            bool valid = Environment.GetEnvironmentVariable("GEMINI_API_KEY") == "test-agy"
                && Environment.GetEnvironmentVariable("GOOGLE_GEMINI_BASE_URL") == "https://agy.invalid";
            Console.WriteLine(valid ? "selected" : "unexpected");
            return valid ? 0 : 1;
        }
        if (args.Length > 0 && args[0] == "-p") {
            File.WriteAllText(Path.Combine(root, "cli-started"), "1");
            for (int i = 0; i < 1800; ++i) {
                if (File.Exists(Path.Combine(root, "cli-finish"))) break;
                Thread.Sleep(25);
            }
            File.WriteAllText(Path.Combine(root, "cli-finished"), "1");
            return 0;
        }
        Console.WriteLine(Environment.GetEnvironmentVariable("CC_PET_FIXTURE_READY"));
        string line;
        bool refreshed = false;
        while ((line = Console.ReadLine()) != null) {
            File.AppendAllText(Path.Combine(root, "commands.jsonl"), line + "\n");
            if (line.Contains("\"quit\"")) break;
            if (!refreshed && File.Exists(Path.Combine(root, "request-refresh"))) {
                refreshed = true;
                Console.WriteLine("{\"event\":\"tray-menu\",\"id\":\"refresh\"}");
                File.WriteAllText(Path.Combine(root, "refresh-sent"), "1");
            }
        }
        return 0;
    }
}
