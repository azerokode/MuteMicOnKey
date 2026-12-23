# exe에 포함되는 라이브러리와 글꼴의 라이선스 고지문을 한 파일로 모은다.
param([Parameter(Mandatory)][string]$Output)
$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'

$metadata = cargo metadata --format-version 1 --locked --filter-platform $target | ConvertFrom-Json
if ($LASTEXITCODE) { throw 'cargo metadata 실패' }
$used = cargo tree --locked -e normal --target $target --prefix none -f '{p}' | ForEach-Object { ($_ -split ' ')[0, 1] -join ' ' }
if ($LASTEXITCODE) { throw 'cargo tree 실패' }
$used = [Collections.Generic.HashSet[string]]@($used)
$packages = $metadata.packages |
    Where-Object { $_.source -and $used.Contains("$($_.name) v$($_.version)") } | Sort-Object name, version

$text = [Text.StringBuilder]::new()
$null = $text.AppendLine("MuteMicOnKey includes the following third-party software.`n")
# 패키지에 라이선스 파일이 없을 때 넣는 전문
$mit = @'
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
'@
foreach ($p in $packages) {
    $dir = Split-Path $p.manifest_path
    $files = @(Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(licen[sc]e|copying|copyright|notice|unlicense)' })
    # epaint_default_fonts: 글꼴별 라이선스
    if (Test-Path "$dir/fonts") { $files += @(Get-ChildItem "$dir/fonts" -Filter *.txt) }
    $null = $text.AppendLine(('=' * 80) + "`n$($p.name) $($p.version)`nLicense: $($p.license)`nAuthors: $($p.authors -join ', ')`nSource: $($p.repository)")
    foreach ($f in $files) {
        $null = $text.AppendLine("`n--- $($f.Name) ---`n" + [IO.File]::ReadAllText($f.FullName))
    }
    if (-not $files) {
        if ($p.license -match '\bMIT\b') {
            $null = $text.AppendLine("`n--- MIT License ---`nCopyright (c) $($p.authors -join ', ')`n`n$mit")
        } elseif ($p.license -ne 'BSL-1.0') {
            # BSL-1.0은 실행 파일로 배포할 때 전문을 요구하지 않는다.
            throw "라이선스 전문이 없습니다: $($p.name) $($p.version) ($($p.license))"
        }
    }
}
$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
[IO.File]::WriteAllText($path, $text.ToString())
"$(@($packages).Count) packages -> $path"
