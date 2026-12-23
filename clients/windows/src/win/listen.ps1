# Local diagnostics contain only fixed event names, timing and recognition metrics.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$timer = [Diagnostics.Stopwatch]::StartNew()
$logPath = Join-Path $env:USERPROFILE '.freefall\voice.log'
function Write-VoiceEvent([string]$event) {
    try {
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($logPath))
        if ([IO.File]::Exists($logPath) -and (Get-Item -LiteralPath $logPath).Length -gt 1MB) {
            [IO.File]::Copy($logPath, "$logPath.1", $true)
            [IO.File]::WriteAllText($logPath, '')
        }
        $row = '{0:o} pid={1} elapsed_ms={2} {3}' -f [DateTime]::UtcNow,$PID,$timer.ElapsedMilliseconds,$event
        [IO.File]::AppendAllText($logPath, $row + [Environment]::NewLine)
    } catch {
        [Console]::Error.WriteLine('LOG_FAILED')
    }
}

$source = if ($wave) { 'synthetic' } else { 'default_microphone' }
$threshold = 0.35
$stage = 'initialize'
Write-VoiceEvent "start source=$source language=en-US threshold=$threshold"
try {
    Add-Type -AssemblyName System.Speech
    $engine = [System.Speech.Recognition.SpeechRecognitionEngine]::new([Globalization.CultureInfo]::GetCultureInfo('en-US'))
    # Short commands compete poorly with unconstrained desktop dictation.
    $phrases = [System.Speech.Recognition.Choices]::new([string[]]@(
        'open notepad', 'open chrome', 'open google chrome', 'open calculator',
        'open edge', 'open file explorer', 'confirm', 'cancel', 'stop', 'stop listening',
        'do not confirm', 'no', 'exit', 'goodbye'
    ))
    $builder = [System.Speech.Recognition.GrammarBuilder]::new()
    $builder.Culture = $engine.RecognizerInfo.Culture
    $builder.Append($phrases)
    $commands = [System.Speech.Recognition.Grammar]::new($builder)
    $commands.Name = 'command'
    $engine.LoadGrammar($commands)
    $engine.LoadGrammar([System.Speech.Recognition.DictationGrammar]::new())
    $engine.EndSilenceTimeout = [TimeSpan]::FromMilliseconds(850)
    $engine.EndSilenceTimeoutAmbiguous = [TimeSpan]::FromMilliseconds(1250)
    $stage = 'open_input'
    if ($wave) {
        $engine.SetInputToWaveStream($wave)
    } else {
        $engine.SetInputToDefaultAudioDevice()
        [Console]::Error.WriteLine('READY')
        [Console]::Error.Flush()
    }
    $stage = 'recognize'
    Write-VoiceEvent "ready timeout_s=12 sample_rate=$($engine.AudioFormat.SamplesPerSecond) bits=$($engine.AudioFormat.BitsPerSample)"
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $result = $engine.Recognize([TimeSpan]::FromSeconds(12))
        if (!$result) {
            Write-VoiceEvent "no_result attempt=$attempt"
            [Console]::Error.WriteLine('SILENCE')
            break
        }
        $confidence = $result.Confidence.ToString('F4', [Globalization.CultureInfo]::InvariantCulture)
        $grammar = if ($result.Grammar -eq $commands) { 'command' } else { 'dictation' }
        $status = if ($result.Confidence -ge $threshold) { 'accepted' } else { 'unclear' }
        Write-VoiceEvent "$status attempt=$attempt grammar=$grammar confidence=$confidence duration_ms=$([int]$result.Audio.Duration.TotalMilliseconds)"
        if ($status -eq 'accepted') {
            [Console]::WriteLine($result.Text)
            break
        }
        if ($wave -or $attempt -eq 3) {
            [Console]::Error.WriteLine('UNCLEAR')
            break
        }
        [Console]::Error.WriteLine('RETRY')
        [Console]::Error.Flush()
    }
} catch {
    $failure = $_.Exception.GetBaseException()
    Write-VoiceEvent "error stage=$stage type=$($failure.GetType().Name) hresult=$($failure.HResult)"
    exit 1
} finally {
    if ($engine) { $engine.Dispose() }
}
