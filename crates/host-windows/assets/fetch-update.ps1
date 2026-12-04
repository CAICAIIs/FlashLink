# Windows PowerShell 5.1. Write only the raw response body to stdout.
param([Net.IWebProxy]$proxy = [Net.WebRequest]::GetSystemWebProxy())

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::SystemDefault
$proxy.Credentials = [Net.CredentialCache]::DefaultNetworkCredentials
$clock = [Diagnostics.Stopwatch]::StartNew()
$timeout = [int]$env:FLASHLINK_FETCH_TIMEOUT_MS
$uri = [Uri]$env:FLASHLINK_FETCH_URL
$stdout = [Console]::OpenStandardOutput()
$buffer = New-Object byte[] 65536

function Wait-Transfer([Threading.Tasks.Task]$task, [int]$limit) {
    $remaining = $timeout - $clock.ElapsedMilliseconds
    if ($remaining -le 0 -or !$task.Wait([int][Math]::Min([long]$limit, $remaining))) {
        throw 'Update request timed out'
    }
}

for ($redirects = 0; $redirects -le 6; $redirects++) {
    if (!$uri.IsAbsoluteUri -or $uri.Scheme -ne 'https') { throw 'Expected an HTTPS update URL' }
    $request = [Net.HttpWebRequest]::CreateHttp($uri)
    $request.UserAgent = 'FlashLink-Updater'
    $request.Proxy = $proxy
    $request.AllowAutoRedirect = $false
    $response = $null
    try {
        $headers = $request.GetResponseAsync()
        Wait-Transfer $headers 10000
        $response = $headers.Result
        $status = [int]$response.StatusCode
        if ($status -in 301,302,303,307,308) {
            $location = $response.Headers['Location']
            if (!$location) { throw 'Missing redirect URL' }
            $uri = [Uri]::new($uri, $location)
            continue
        }
        if ($status -ne 200) { throw "HTTP $status" }
        $body = $response.GetResponseStream()
        while ($true) {
            $read = $body.ReadAsync($buffer, 0, $buffer.Length)
            Wait-Transfer $read $timeout
            $count = $read.Result
            if ($count -eq 0) { break }
            $stdout.Write($buffer, 0, $count)
        }
        exit 0
    } finally {
        $request.Abort()
        if ($response) { $response.Dispose() }
    }
}
throw 'Too many update redirects'
