[Console]::OutputEncoding=[Text.Encoding]::UTF8
$OutputEncoding=[Text.Encoding]::UTF8
$PSDefaultParameterValues['Out-File:Encoding']='utf8'
function global:__ccEnc([string]$Target){
  if([string]::IsNullOrEmpty($Target)){return $null}
  try{
    $prov=$null;$drive=$null
    $full=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Target,[ref]$prov,[ref]$drive)
    if($prov.Name -ne 'FileSystem' -or [IO.Directory]::Exists($full)){return $null}
    if(-not [IO.File]::Exists($full)){return 'UTF8'}
    $fs=New-Object IO.FileStream($full,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::ReadWrite)
    try{
      $len=[int][Math]::Min($fs.Length,16777216)
      if($len -eq 0){return 'UTF8'}
      $buf=New-Object byte[] $len;$n=0
      while($n -lt $len){$r=$fs.Read($buf,$n,$len-$n);if($r -le 0){break};$n+=$r}
    }finally{$fs.Dispose()}
    if($n -ge 2 -and $buf[0] -eq 255 -and $buf[1] -eq 254){return 'Unicode'}
    if($n -ge 2 -and $buf[0] -eq 254 -and $buf[1] -eq 255){return 'BigEndianUnicode'}
    if($n -ge 3 -and $buf[0] -eq 239 -and $buf[1] -eq 187 -and $buf[2] -eq 191){return 'UTF8'}
    if([Array]::IndexOf($buf,[byte]0,0,$n) -ge 0){return $null}
    try{$null=(New-Object Text.UTF8Encoding($false,$true)).GetDecoder().GetCharCount($buf,0,$n,$false);return 'UTF8'}catch{return 'Default'}
  }catch{return $null}
}
function global:__ccRun($Command,$Params,$Pipe,$Caller){
  $Params['ErrorAction']='SilentlyContinue';$ev=$null
  if($null -eq $Pipe){& $Command @Params -ErrorVariable ev}else{$Pipe|& $Command @Params -ErrorVariable ev}
  foreach($x in $ev){$Caller.WriteError($x)}
}
function global:__ccCopy($Bound,[string[]]$Drop){
  $p=@{};foreach($k in $Bound.Keys){if($Drop -notcontains $k){$p[$k]=$Bound[$k]}};return $p
}
function global:__ccTarget($Params){
  if($Params.ContainsKey('LiteralPath')){return @($Params['LiteralPath'])[0]}
  $first=@($Params['Path'])[0]
  if([string]::IsNullOrEmpty($first)){return $null}
  $found=@(Resolve-Path -Path $first -ErrorAction SilentlyContinue)
  if($found.Count){return $found[0].Path}
  return $first
}
function global:Get-Content{
  [CmdletBinding(DefaultParameterSetName='Path')]
  param(
    [Parameter(ParameterSetName='Path',Mandatory=$true,Position=0,ValueFromPipelineByPropertyName=$true)][string[]]$Path,
    [Parameter(ParameterSetName='LiteralPath',Mandatory=$true,ValueFromPipelineByPropertyName=$true)][Alias('PSPath')][string[]]$LiteralPath,
    [long]$ReadCount,[Alias('First','Head')][long]$TotalCount,[Alias('Last')][int]$Tail,[switch]$Raw,[switch]$Wait,[string]$Delimiter,
    [string]$Filter,[string[]]$Include,[string[]]$Exclude,[switch]$Force,[string]$Stream,[pscredential]$Credential,$Encoding)
  process{
    $p=__ccCopy $PSBoundParameters @()
    if($p.ContainsKey('Encoding') -or $p.ContainsKey('Filter') -or $p.ContainsKey('Include') -or $p.ContainsKey('Exclude') -or $p.ContainsKey('Stream')){
      __ccRun 'Microsoft.PowerShell.Management\Get-Content' $p $null $PSCmdlet;return}
    $targets=@()
    if($PSCmdlet.ParameterSetName -eq 'LiteralPath'){$targets=$LiteralPath}
    else{foreach($x in $Path){$found=@(Resolve-Path -Path $x -ErrorAction SilentlyContinue);if($found.Count){$targets+=$found|ForEach-Object{$_.Path}}else{$targets+=$x}}}
    foreach($t in $targets){
      $q=__ccCopy $p @('Path','LiteralPath');$q['LiteralPath']=$t
      $e=__ccEnc $t;if($e){$q['Encoding']=$e}
      __ccRun 'Microsoft.PowerShell.Management\Get-Content' $q $null $PSCmdlet
    }
  }
}
function global:__ccWrite($Command,$Bound,$Items,$Caller){
  $p=__ccCopy $Bound @('Value')
  if(-not $p.ContainsKey('Encoding') -and -not $p.ContainsKey('Stream')){$e=__ccEnc (__ccTarget $p);if($e){$p['Encoding']=$e}}
  $p['Value']=$Items.ToArray()
  __ccRun $Command $p $null $Caller
}
function global:Set-Content{
  [CmdletBinding(DefaultParameterSetName='Path',SupportsShouldProcess=$true)]
  param(
    [Parameter(ParameterSetName='Path',Mandatory=$true,Position=0,ValueFromPipelineByPropertyName=$true)][string[]]$Path,
    [Parameter(ParameterSetName='LiteralPath',Mandatory=$true,ValueFromPipelineByPropertyName=$true)][Alias('PSPath')][string[]]$LiteralPath,
    [Parameter(Mandatory=$true,Position=1,ValueFromPipeline=$true,ValueFromPipelineByPropertyName=$true)][AllowNull()][AllowEmptyCollection()][AllowEmptyString()][object[]]$Value,
    [switch]$PassThru,[switch]$NoNewline,[switch]$Force,[string]$Filter,[string[]]$Include,[string[]]$Exclude,[string]$Stream,[pscredential]$Credential,$Encoding)
  begin{$items=New-Object System.Collections.ArrayList}
  process{if($null -ne $Value){foreach($v in $Value){[void]$items.Add($v)}}}
  end{__ccWrite 'Microsoft.PowerShell.Management\Set-Content' $PSBoundParameters $items $PSCmdlet}
}
function global:Add-Content{
  [CmdletBinding(DefaultParameterSetName='Path',SupportsShouldProcess=$true)]
  param(
    [Parameter(ParameterSetName='Path',Mandatory=$true,Position=0,ValueFromPipelineByPropertyName=$true)][string[]]$Path,
    [Parameter(ParameterSetName='LiteralPath',Mandatory=$true,ValueFromPipelineByPropertyName=$true)][Alias('PSPath')][string[]]$LiteralPath,
    [Parameter(Mandatory=$true,Position=1,ValueFromPipeline=$true,ValueFromPipelineByPropertyName=$true)][AllowNull()][AllowEmptyCollection()][AllowEmptyString()][object[]]$Value,
    [switch]$PassThru,[switch]$NoNewline,[switch]$Force,[string]$Filter,[string[]]$Include,[string[]]$Exclude,[string]$Stream,[pscredential]$Credential,$Encoding)
  begin{$items=New-Object System.Collections.ArrayList}
  process{if($null -ne $Value){foreach($v in $Value){[void]$items.Add($v)}}}
  end{__ccWrite 'Microsoft.PowerShell.Management\Add-Content' $PSBoundParameters $items $PSCmdlet}
}
function global:Import-Csv{
  [CmdletBinding(DefaultParameterSetName='Delimiter')]
  param(
    [Parameter(Position=0,ValueFromPipelineByPropertyName=$true)][string[]]$Path,
    [Parameter(ValueFromPipelineByPropertyName=$true)][Alias('PSPath')][string[]]$LiteralPath,
    [Parameter(ParameterSetName='Delimiter',Position=1)][char]$Delimiter,
    [Parameter(ParameterSetName='UseCulture',Mandatory=$true)][switch]$UseCulture,
    [string[]]$Header,$Encoding)
  process{
    $p=__ccCopy $PSBoundParameters @()
    if(-not $p.ContainsKey('Encoding')){$e=__ccEnc (__ccTarget $p);if($e){$p['Encoding']=$e}}
    __ccRun 'Microsoft.PowerShell.Utility\Import-Csv' $p $null $PSCmdlet
  }
}
function global:Export-Csv{
  [CmdletBinding(DefaultParameterSetName='Delimiter',SupportsShouldProcess=$true)]
  param(
    [Parameter(Mandatory=$true,ValueFromPipeline=$true,ValueFromPipelineByPropertyName=$true)][psobject]$InputObject,
    [Parameter(Position=0)][string]$Path,[Alias('PSPath')][string]$LiteralPath,
    [switch]$Force,[switch]$NoClobber,[Alias('NTI')][switch]$NoTypeInformation,[switch]$Append,
    [Parameter(ParameterSetName='Delimiter',Position=1)][char]$Delimiter,
    [Parameter(ParameterSetName='UseCulture')][switch]$UseCulture,$Encoding)
  begin{$items=New-Object System.Collections.ArrayList}
  process{[void]$items.Add($InputObject)}
  end{
    $p=__ccCopy $PSBoundParameters @('InputObject')
    if(-not $p.ContainsKey('Encoding')){$e=__ccEnc (__ccTarget $p);if($e){$p['Encoding']=$e}}
    __ccRun 'Microsoft.PowerShell.Utility\Export-Csv' $p $items.ToArray() $PSCmdlet
  }
}
