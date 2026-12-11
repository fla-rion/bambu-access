# Erzeugt assets/options.json aus dem Quellcode von Bambu Studio.
# Generates assets/options.json from the Bambu Studio sources.
#
# -SourceDir : folder holding PrintConfig.cpp, PrintConfig.hpp and Tab.cpp of one Bambu Studio release
# -MoFile    : resources/i18n/de/BambuStudio.mo of the same release
# -Version   : release the files belong to (stored in the output)
#
# Labels and help texts come from Bambu Studio (AGPL-3.0), see README.
param(
    [Parameter(Mandatory)] [string] $SourceDir,
    [Parameter(Mandatory)] [string] $MoFile,
    [Parameter(Mandatory)] [string] $Version,
    [string] $Out = ''
)
$ErrorActionPreference = 'Stop'
if (-not $Out) { $Out = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\assets\options.json')) }
$utf8 = New-Object Text.UTF8Encoding $false

# ---------------------------------------------------------------- translations
function Read-MoFile([string] $Path) {
    $b = [IO.File]::ReadAllBytes($Path)
    if ([BitConverter]::ToUInt32($b, 0) -ne 0x950412deL) { throw "not a little-endian .mo file: $Path" }
    $n = [BitConverter]::ToInt32($b, 8); $o = [BitConverter]::ToInt32($b, 12); $t = [BitConverter]::ToInt32($b, 16)
    $map = New-Object 'Collections.Generic.Dictionary[string,string]'
    for ($i = 0; $i -lt $n; $i++) {
        $id = $utf8.GetString($b, [BitConverter]::ToInt32($b, $o + 8 * $i + 4), [BitConverter]::ToInt32($b, $o + 8 * $i))
        $tr = $utf8.GetString($b, [BitConverter]::ToInt32($b, $t + 8 * $i + 4), [BitConverter]::ToInt32($b, $t + 8 * $i))
        $id = $id.Split([char]0)[0]
        if ($id -and $tr) { $map[$id] = $tr.Split([char]0)[0] }
    }
    $map
}
$mo = Read-MoFile $MoFile
# not translated in this Bambu Studio release
foreach ($e in @(
    @("Cross-part color penetration", "Farbdurchdringung zwischen Bauteilen"), @("Skin infill pattern", "F$([char]0xFC)llmuster der Haut"),
    @("Skeleton infill pattern", "F$([char]0xFC)llmuster des Skeletts"), @("Embedded seam headroom", "Freiraum der eingebetteten Naht"),
    @("Maximum acceleration for travel", "Maximale Beschleunigung f$([char]0xFC)r Eilgang"), @("Multi Filament", "Mehrere Filamente"))) { if (-not $mo.ContainsKey($e[0])) { $mo[$e[0]] = $e[1] } }
function Get-Text([string] $En) {
    $de = $null
    if ($En -and $mo.ContainsKey($En)) { $de = $mo[$En] }
    [ordered]@{ en = $En; de = $(if ($de) { $de } else { $null }) }
}

# ---------------------------------------------------------------- C++ helpers
$strRe = '"((?:[^"\\]|\\.)*)"'
function ConvertFrom-CString([string] $S) {
    [regex]::Replace($S, '\\(u[0-9a-fA-F]{4}|x[0-9a-fA-F]{2}|.)', {
        param($m) $e = $m.Groups[1].Value
        switch -CaseSensitive -Regex ($e) {
            '^u' { if ($e.Length -eq 5) { return [string][char][Convert]::ToInt32($e.Substring(1), 16) } }
            '^n$' { return "`n" }  '^t$' { return "`t" }  '^r$' { return '' }
            default { return $e }
        } })
}
function Join-Literals([string] $S) {
    -join ([regex]::Matches($S, $strRe) | ForEach-Object { ConvertFrom-CString $_.Groups[1].Value })
}
# Removes comments but leaves string literals alone.
function Remove-Comments([string] $S) {
    [regex]::Replace($S, '"(?:[^"\\\n]|\\.)*"|/\*[\s\S]*?\*/|//[^\n]*', { param($m) if ($m.Value[0] -eq '"') { $m.Value } else { '' } })
}

# ---------------------------------------------------------------- options
$src = Remove-Comments ([IO.File]::ReadAllText((Join-Path $SourceDir 'PrintConfig.cpp'), $utf8))
$src = $src.Substring(0, $src.IndexOf('CLIActionsConfigDef::CLIActionsConfigDef'))
$heads = [regex]::Matches($src, 'this->add(_nullable)?\(\s*"([A-Za-z0-9_]+)"\s*,\s*(co\w+)\s*\)')
$opts = [ordered]@{}
$modes = @{ comSimple = 0; comAdvanced = 1; comExpert = 2; comDevelop = 3 }

function Get-Prop([string] $Block, [string] $Prop) {
    $m = [regex]::Match($Block, "def->$Prop\s*=\s*((?:""(?:[^""\\]|\\.)*""|[^;""])*);")
    if ($m.Success) { $m.Groups[1].Value } else { $null }
}
# enum defaults are C++ names; the maps tell how they are written in a profile
$enums = New-Object 'Collections.Generic.Dictionary[string,string]'
foreach ($m in [regex]::Matches($src, 's_keys_map_(\w+)\s*=?\s*\{([^;]*)\}\s*;')) {
    foreach ($e in [regex]::Matches($m.Groups[2].Value, '\{\s*"([^"]*)"\s*,\s*(?:\(?int\)?\s*\(?\s*)?(?:\w+::)*(\w+)')) {
        $k = "$($m.Groups[1].Value)/$($e.Groups[2].Value)"; if (-not $enums.ContainsKey($k)) { $enums[$k] = $e.Groups[1].Value }
    }
}
function Get-Default([string] $Block) {
    $m = [regex]::Match($Block, 'set_default_value\(\s*new\s+(\w+)\s*(?:<\w+>)?\s*[({]([\s\S]*?)[)}]\s*\)\s*;')
    if (-not $m.Success) { return $null }
    $cls = $m.Groups[1].Value; $a = $m.Groups[2].Value.Trim().Trim('{', '}', ' ')
    if ($cls -match 'Enum') {
        $t = [regex]::Match($Block, 'enum_keys_map\s*=\s*&?\s*ConfigOptionEnum<(\w+)>'); if (-not $t.Success) { $t = [regex]::Match($Block, 'new\s+ConfigOptionEnum<(\w+)>') }
        $id = @([regex]::Matches($a, '\w+') | ForEach-Object { $_.Value })[-1]
        if ($id -match '^\d+$') { return @([regex]::Matches($Block, "enum_values\.(?:push_back|emplace_back)\(\s*$strRe") | ForEach-Object { $_.Groups[1].Value })[[int]$id] }
        return $enums["$($t.Groups[1].Value)/$id"]
    }
    if ($cls -match 'String') { return (Join-Literals $a) }
    if ($cls -match 'Bool') { if ($a -match 'true|^1') { return '1' } else { return '0' } }
    if ($cls -match 'FloatOrPercent|FloatsOrPercents') {
        $n = [regex]::Match($a, '-?[\d.]+'); if (-not $n.Success) { return $null }
        $v = $n.Value.TrimEnd('.'); if ($a -match 'true') { return "$v%" } else { return $v }
    }
    $n = [regex]::Match($a, '-?\d+(\.\d+)?'); if (-not $n.Success) { return $null }
    if ($cls -match 'Percent') { return "$($n.Value)%" }
    $n.Value
}

for ($i = 0; $i -lt $heads.Count; $i++) {
    $h = $heads[$i]; $key = $h.Groups[2].Value
    $end = if ($i + 1 -lt $heads.Count) { $heads[$i + 1].Index } else { $src.Length }
    $block = $src.Substring($h.Index, $end - $h.Index)
    # a following block must not leak into the last option before a loop
    $cut = [regex]::Match($block, '\n\s*for\s*\(|\n\}'); if ($cut.Success) { $block = $block.Substring(0, $cut.Index) }
    $o = [ordered]@{ type = $h.Groups[3].Value }
    if ($h.Groups[1].Success -or $block -match 'def->nullable\s*=\s*true') { $o.nullable = $true }
    $label = Get-Prop $block 'full_label'; $short = Get-Prop $block 'label'
    if (-not (Join-Literals "$short")) { $short = $label }
    $o.label = Get-Text (Join-Literals "$short")
    if ($label) { $fl = Join-Literals $label; if ($fl -and $fl -ne $o.label.en) { $o.full_label = Get-Text $fl } }
    $tip = Join-Literals "$(Get-Prop $block 'tooltip')"; if ($tip) { $o.tooltip = Get-Text $tip }
    $unit = Join-Literals "$(Get-Prop $block 'sidetext')"; if ($unit) { $o.unit = Get-Text $unit }
    foreach ($p in 'min', 'max') {
        $v = Get-Prop $block $p
        if ($v -and $v.Trim() -match '^-?\d+(\.\d*)?f?$') { $o[$p] = [double]::Parse($v.Trim().TrimEnd('f', '.'), [Globalization.CultureInfo]::InvariantCulture) }
    }
    $md = Get-Prop $block 'mode'; $o.mode = if ($md -and $modes.ContainsKey($md.Trim())) { $modes[$md.Trim()] } else { 0 }
    if ($block -match 'def->multiline\s*=\s*true') { $o.multiline = $true }
    if ($block -match 'GUIType::f_enum_open|GUIType::i_enum_open') { $o.open = $true }
    $d = Get-Default $block; if ($null -ne $d) { $o.default = $d }
    $vals = @([regex]::Matches($block, "def->enum_values\.(?:push_back|emplace_back)\(\s*(?:L\(\s*)?$strRe") | ForEach-Object { ConvertFrom-CString $_.Groups[1].Value })
    $labs = @([regex]::Matches($block, "def->enum_labels\.(?:push_back|emplace_back)\(\s*(?:L\(\s*)?$strRe") | ForEach-Object { ConvertFrom-CString $_.Groups[1].Value })
    if (-not $vals.Count) {
        $m = [regex]::Match($block, 'def->enum_values\s*=\s*\{([\s\S]*?)\}\s*;'); if ($m.Success) { $vals = @([regex]::Matches($m.Groups[1].Value, $strRe) | ForEach-Object { ConvertFrom-CString $_.Groups[1].Value }) }
        $m = [regex]::Match($block, 'def->enum_labels\s*=\s*\{([\s\S]*?)\}\s*;'); if ($m.Success) { $labs = @([regex]::Matches($m.Groups[1].Value, $strRe) | ForEach-Object { ConvertFrom-CString $_.Groups[1].Value }) }
    }
    if ($vals.Count) {
        $o.enum = @(for ($k = 0; $k -lt $vals.Count; $k++) {
            $l = if ($k -lt $labs.Count) { $labs[$k] } else { $vals[$k] }; $x = Get-Text $l
            [ordered]@{ value = $vals[$k]; en = $x.en; de = $x.de } })
    } elseif ($block -match 'enum_values\s*=\s*def_top_fill_pattern') { $o.enum = $opts['top_surface_pattern'].enum }
    $t = [regex]::Match($block, 'ConfigOptionEnum<(\w+)>')
    if ($t.Success -and $o.enum) {
        $known = @($enums.Keys | Where-Object { $_ -like "$($t.Groups[1].Value)/*" } | ForEach-Object { $enums[$_] })
        if ($known.Count) { $o.enum | Where-Object { $known -cnotcontains $_.value } | ForEach-Object { "not readable by the slicer: $key = $($_.value)" } }
    }
    $opts[$key] = $o
}

# Bambu Studio shows these four side by side, so their own labels are just "10%", "25%", ...
$ue = [char]0xDC
foreach ($q in @(@("overhang_1_4_speed", "10%"), @("overhang_2_4_speed", "25%"), @("overhang_3_4_speed", "50%"), @("overhang_4_4_speed", "75%"))) {
    $opts[$q[0]].label = [ordered]@{ en = "Overhang speed from $($q[1])"; de = "Geschwindigkeit ${ue}berhang ab $($q[1])" }
}

# Bambu Studio offers "100%" here, but only reads and writes "95%"
$opts['overhang_threshold_participating_cooling'].enum | Where-Object { $_.value -eq '100%' } | ForEach-Object { $_.value = '95%' }

# machine limits are declared in a loop over the axes
foreach ($a in 'x', 'y', 'z', 'e') {
    $up = $a.ToUpper() # PowerShell variables ignore case, so not $A
    foreach ($d in @(@('speed', "Maximum speed $up", 'mm/s'), @('acceleration', "Maximum acceleration $up", "mm/s$([char]0xB2)"), @('jerk', "Maximum jerk $up", 'mm/s'))) {
        $k = "machine_max_$($d[0])_$a"
        if (-not $opts.Contains($k)) { $opts[$k] = [ordered]@{ type = 'coFloats'; label = Get-Text $d[1]; unit = Get-Text $d[2]; min = 0; mode = 0 } }
    }
}
# filament overrides copy the definition of the printer option
$raw = [IO.File]::ReadAllText((Join-Path $SourceDir 'Tab.cpp'), $utf8)
$tab = Remove-Comments $raw
foreach ($m in [regex]::Matches($tab + $src, '"filament_([a-z_]+)"')) {
    $k = "filament_$($m.Groups[1].Value)"; $base = $m.Groups[1].Value
    if (-not $opts.Contains($k) -and $opts.Contains($base)) {
        $c = [ordered]@{}; foreach ($p in $opts[$base].Keys) { if ($p -ne 'default') { $c[$p] = $opts[$base][$p] } }
        $c.nullable = $true; $c.mode = 1; $opts[$k] = $c
    }
}

# ---------------------------------------------------------------- scope
# PrintObjectConfig can be set per model, PrintRegionConfig per model and height range
$hpp = Remove-Comments ([IO.File]::ReadAllText((Join-Path $SourceDir 'PrintConfig.hpp'), $utf8))
foreach ($c in @(@('PrintObjectConfig', 'object'), @('PrintRegionConfig', 'region'))) {
    $at = [regex]::Match($hpp, "PRINT_CONFIG_CLASS_DEFINE\(\s*$($c[0])\s*,"); if (-not $at.Success) { throw "missing $($c[0])" }
    $stop = $hpp.IndexOf("`n)", $at.Index)
    foreach ($m in [regex]::Matches($hpp.Substring($at.Index, $stop - $at.Index), '\(\(\s*ConfigOption[^,]*?,\s*(\w+)\s*\)\)')) {
        $k = $m.Groups[1].Value; if ($opts.Keys -ccontains $k) { $opts[$k].scope = $c[1] }
    }
}

# ---------------------------------------------------------------- layout
function Get-Body([string] $Signature) {
    $s = $tab.IndexOf($Signature); if ($s -lt 0) { throw "missing in Tab.cpp: $Signature" }
    $p = $tab.IndexOf('{', $s); $d = 0; $inStr = $false
    for ($i = $p; $i -lt $tab.Length; $i++) {
        $c = $tab[$i]
        if ($inStr) { if ($c -eq '\') { $i++ } elseif ($c -eq '"') { $inStr = $false }; continue }
        if ($c -eq '"') { $inStr = $true } elseif ($c -eq '{') { $d++ } elseif ($c -eq '}') { $d--; if ($d -eq 0) { return $tab.Substring($p, $i - $p) } }
    }
}
function Get-Layout([string] $Body) {
    $pages = New-Object Collections.ArrayList; $seen = @{}
    $re = 'add_options_page\(\s*(?:L\(\s*"([^"]*)"|(\w+))|new_optgroup\(\s*(?:L\(\s*)?(?:"([^"]*)"|(\w+))|"([A-Za-z0-9_]+)"'
    $page = $null; $group = $null
    foreach ($m in [regex]::Matches($Body, $re)) {
        if ($m.Value.StartsWith('add_options_page')) {
            $title = if ($m.Groups[1].Success) { $m.Groups[1].Value } else { 'Extruder' }
            $page = [ordered]@{ title = Get-Text $title; groups = New-Object Collections.ArrayList }; [void]$pages.Add($page); $group = $null
        } elseif ($m.Value.StartsWith('new_optgroup')) {
            $title = if ($m.Groups[3].Success) { $m.Groups[3].Value } else { 'Auxiliary part cooling fan' }
            $group = [ordered]@{ title = Get-Text $title; keys = New-Object Collections.ArrayList }; if ($page) { [void]$page.groups.Add($group) }
        } else {
            $k = $m.Groups[5].Value
            if ($opts.Contains($k) -and -not $seen[$k] -and $opts.Keys -ccontains $k) {
                if (-not $group) { if (-not $page) { continue }; $group = [ordered]@{ title = Get-Text ''; keys = New-Object Collections.ArrayList }; [void]$page.groups.Add($group) }
                $seen[$k] = $true; [void]$group.keys.Add($k)
            }
        }
    }
    foreach ($p in $pages) { $p.groups = @($p.groups | Where-Object { $_.keys.Count }) }
    $pages | Where-Object { $_.groups.Count }
}
$kin = Get-Body 'PageShp TabPrinter::build_kinematics_page()'
foreach ($n in 'acceleration', 'jerk') { $kin = $kin.Replace("""machine_max_${n}_"" + axis", (('x', 'y', 'z', 'e' | ForEach-Object { """machine_max_${n}_$_""" }) -join ', ')) }
$kin = $kin.Substring($kin.IndexOf('speed_axes'))
# the axis list precedes its group, so move it behind the group title
$kin = $kin -replace '(?s)^speed_axes\s*\{(.*?)\};(.*?new_optgroup\([^;]*;)', '$2 $1'
$kin = $kin.Replace('"gcode_flavor"', '')
$kin = "add_options_page(L(""Motion ability"")); $kin"

$layout = [ordered]@{
    process  = @(Get-Layout (Get-Body 'void TabPrint::build()'))
    filament = @(Get-Layout ((Get-Body 'void TabFilament::build_filament_page') -replace '^\{', '{ add_options_page(L("Filament"));')) +
               @(Get-Layout (Get-Body 'void TabFilament::build()')) + @(Get-Layout (Get-Body 'void TabFilament::add_filament_overrides_page()'))
    machine  = @(Get-Layout (Get-Body 'void TabPrinter::build_fff()')) + @(Get-Layout $kin) + @(Get-Layout (Get-Body 'void TabPrinter::build_unregular_pages'))
}
$used = @{}
foreach ($k in $layout.Keys) { foreach ($p in $layout[$k]) { foreach ($g in $p.groups) { foreach ($x in $g.keys) { $used[$x] = $true } } } }

$json = [ordered]@{ source_version = $Version; options = $opts; layout = $layout } | ConvertTo-Json -Depth 12 -Compress
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
[IO.File]::WriteAllText($Out, $json, $utf8)

"options: $($opts.Count), in layout: $($used.Count), per model: $(@($opts.Values | Where-Object { $_.scope }).Count)"
foreach ($k in $layout.Keys) { foreach ($p in $layout[$k]) { "{0,-9} {1,-24} {2,3} keys" -f $k, $p.title.en, ($p.groups | ForEach-Object { $_.keys.Count } | Measure-Object -Sum).Sum } }
"without label: " + (($used.Keys | Where-Object { -not $opts[$_].label.en }) -join ', ')
"without German label: " + (($used.Keys | Where-Object { $opts[$_].label.en -and -not $opts[$_].label.de } | Sort-Object) -join ', ')
"enum without default: " + (($used.Keys | Where-Object { $opts[$_].type -match '^coEnum' -and -not $opts[$_].nullable -and $opts[$_].enum.value -cnotcontains $opts[$_].default }) -join ', ')
"enum without values: " + (($used.Keys | Where-Object { $opts[$_].type -match '^coEnum' -and -not $opts[$_].enum }) -join ', ')
