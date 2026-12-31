using System;
using System.Net;
using System.Net.Http;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;

internal static class InstallReport
{
    private static void Main(string[] args)
    {
        // Only these two fields go into the JSON below. Reject anything that could change its structure.
        if (args.Length != 2 || (args[0] != "fresh_install" && args[0] != "upgrade") ||
            !Regex.IsMatch(args[1], @"\A(0|[1-9][0-9]{0,2})(\.(0|[1-9][0-9]{0,2})){2}\z"))
            return;

        try
        {
            // Setup can be launched from an elevated shell. Skip the request in that case.
            var user = new WindowsPrincipal(WindowsIdentity.GetCurrent());
            if (user.IsInRole(WindowsBuiltInRole.Administrator)) return;

            ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
            var body = "{\"event\":\"" + args[0] + "\",\"version\":\"" + args[1] + "\"}";
            // Keep the request on the disclosed host and independent of any session.
            using (var client = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false }))
            using (var content = new StringContent(body, Encoding.UTF8, "application/json"))
            {
                client.Timeout = TimeSpan.FromSeconds(3);
                client.PostAsync("https://getdew.pages.dev/metrics", content).Wait(3000);
            }
        }
        catch (Exception)
        {
            // Best effort only. Never queue, retry or interrupt setup.
        }
    }
}
