[Console]::OutputEncoding=[Text.Encoding]::UTF8
# 이 파일은 명령줄에 실려 간다. 보낼 때 설명 줄과 들여쓰기는 빠진다(`powershell_prelude`).
# 명령마다 도는 곳이다 - 여기서 cmdlet 을 부르면 그 모듈을 읽느라 모든 명령이 1초 늦어진다(함수 안은 괜찮다).
# 백신은 명령줄의 글을 본다 - 비트 연산(-bxor)이 한 번 들었을 뿐인데 PowerShell 시작이 1초 늦어졌다. 고친 뒤에는 시작 시간을 잰다.
$OutputEncoding=[Text.UTF8Encoding]::new($false)
$PSDefaultParameterValues['Out-File:Encoding']='utf8'
# 다른 프로그램이 쓰고 있는 파일도 읽는다.
function global:__ccBytes($File,[long]$From,[long]$Max){
  $fs=[IO.File]::Open($File,'Open','Read','ReadWrite')
  try{
    $n=[int][Math]::Min($fs.Length-$From,$Max);$b=New-Object byte[] $n;$fs.Position=$From;$got=0
    while($got -lt $n){$r=$fs.Read($b,$got,$n-$got);if($r -le 0){throw 'short read'};$got+=$r}
    return ,$b
  }finally{$fs.Dispose()}
}
# 대상 파일의 인코딩·BOM·줄 끝. 이진 파일은 Enc 가 비어 원래 cmdlet 에 맡긴다.
# Own: ASCII 가 아닌 글이나 BOM 이 있어 덧붙일 때 이 인코딩을 지켜야 한다. Bad: 1 = 깨진 UTF-8, 2 = UTF-8 도 코드 페이지도 아니다.
# Any: 값 안의 CRLF 는 `ConvertTo-Json` 같은 cmdlet 이 넣은 것이다(`tools::powershell_script_then`).
function global:__ccInfo([string]$Target){
  $i=@{Enc=$null;Full=$null;Len=[long]0;NoBom=$false;Lf=$false;Own=$false;Bad=0;Any=$false}
  if([string]::IsNullOrEmpty($Target)){return $i}
  try{
    $prov=$null;$drive=$null
    $full=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Target,[ref]$prov,[ref]$drive)
    if($prov.Name -ne 'FileSystem' -or [IO.Directory]::Exists($full)){return $i}
    $i.Full=$full
    # 새 파일은 UTF-8. BOM 이 깨뜨리는 형식이면 BOM 도 뺀다(`undo::bom_breaks_new_file` 과 같은 목록).
    $i.NoBom=$full -match '(^|[\\/.])(jsonl?|[cm]?js|tsx?|jsx|ya?ml|toml|sh|env|gitignore|gitattributes|dockerfile|ini|cfg|conf|rs|go|java|bat|cmd)$'
    if(-not [IO.File]::Exists($full)){$i.Enc='UTF8';return $i}
    $i.Len=(New-Object IO.FileInfo $full).Length
    if($i.Len -eq 0){$i.Enc='UTF8';return $i}
    $buf=__ccBytes $full 0 16777216;$n=$buf.Length
    $i.NoBom=$false;$i.Own=$true
    if($n -ge 2 -and $buf[0] -eq 255 -and $buf[1] -eq 254){$i.Enc='Unicode';return $i}
    if($n -ge 2 -and $buf[0] -eq 254 -and $buf[1] -eq 255){$i.Enc='BigEndianUnicode';return $i}
    $bom=$n -ge 3 -and $buf[0] -eq 239 -and $buf[1] -eq 187 -and $buf[2] -eq 191
    if(-not $bom -and [Array]::IndexOf($buf,[byte]0,0,$n) -ge 0){$i.Own=$false;return $i}
    $i.Lf=[Array]::IndexOf($buf,[byte]10,0,$n) -ge 0 -and [Array]::IndexOf($buf,[byte]13,0,$n) -lt 0
    $i.Enc='UTF8'
    $i.NoBom=-not $bom
    $u=New-Object Text.UTF8Encoding($false,$true)
    try{$i.Own=$u.GetDecoder().GetCharCount($buf,0,$n,$false) -ne $n;return $i}catch{}
    if($bom){$i.Bad=1;return $i}
    # UTF-8 이 아니다. 깨진 UTF-8 인지 코드 페이지인지는 `tools::is_damaged_utf8` 과 같은 기준으로 본다.
    $t=[Text.Encoding]::UTF8.GetString($buf,0,[Math]::Min($n,1048576))
    $all=($t -replace '[\x00-\x7f]','').Length;$bad=$all-($t -replace '[\x00-\x7f\ufffd]','').Length;$good=$all-$bad
    $fits=$true;try{[void](__ccAnsi).GetDecoder().GetCharCount($buf,0,$n,$false)}catch{$fits=$false}
    if($(if($fits){$good -gt 2*$bad}else{$good -gt 0 -and $good -ge $bad})){$i.Bad=1}
    else{$i.Enc='Default';$i.NoBom=$false;if(-not $fits){$i.Bad=2}}
  }catch{}
  return $i
}
function global:__ccAnsi{[Text.Encoding]::GetEncoding([Text.Encoding]::Default.CodePage,[Text.EncoderFallback]::ExceptionFallback,[Text.DecoderFallback]::ExceptionFallback)}
# 원래 cmdlet 을 부르고 그 오류를 부른 쪽의 오류로 넘긴다 - 그래야 `$?` 와 종료 코드가 실패를 안다.
# 읽는 cmdlet 은 try 로 감싸지 않는다 - 파이프 뒤에서 사용자가 던진 오류까지 삼켜 다음 줄이 실행됐다.
function global:__ccRun($Command,$Params,$Pipe,$Caller){
  foreach($k in 'ErrorVariable','OutVariable','OutBuffer','PipelineVariable'){[void]$Params.Remove($k)}
  $Params['ErrorAction']='SilentlyContinue';$ev=$null
  if($Command -like '*\[GI]*'){& $Command @Params -ErrorVariable ev}
  else{try{if($null -eq $Pipe){& $Command @Params -ErrorVariable ev}else{$Pipe|& $Command @Params -ErrorVariable ev}}catch{$Caller.ThrowTerminatingError($_)}}
  foreach($x in $ev){
    if($x -isnot [Management.Automation.ErrorRecord]){$x=if($x -is [Management.Automation.IContainsErrorRecord]){$x.ErrorRecord}else{New-Object Management.Automation.ErrorRecord $x,'ConnectCode','NotSpecified',$null}}
    $Caller.WriteError($x)
  }
}
function global:__ccCopy($Bound,[string[]]$Drop){
  $p=@{};foreach($k in $Bound.Keys){if($Drop -notcontains $k){$p[$k]=$Bound[$k]}};return $p
}
# 와일드카드·거르기(-Include 등)·여러 경로를 파일 하나씩의 매개 변수로 푼다 - 인코딩은 파일마다 다르다.
# 맞는 파일이 없으면 받은 그대로 넘겨 원래 cmdlet 이 답하게 한다.
function global:__ccEach($Params){
  $rest=__ccCopy $Params @('Path','LiteralPath','Filter','Include','Exclude')
  if($Params.ContainsKey('LiteralPath')){foreach($x in @($Params['LiteralPath'])){$q=__ccCopy $rest;$q['LiteralPath']=$x;$q};return}
  $f=__ccCopy $Params @($rest.Keys)
  foreach($x in @($Params['Path'])){
    $found=@(if(-not [string]::IsNullOrEmpty($x)){
      if($f.Count -gt 1){$f['Path']=$x;Get-Item @f -Force -ErrorAction Ignore|?{-not $_.PSIsContainer}|%{$_.PSPath}}
      else{Resolve-Path -Path $x -ErrorAction Ignore|%{$_.Path}}})
    # 이름에 `[id]` 가 든 파일 - 패턴으로는 맞지 않아도 적힌 그대로 있다.
    if(-not $found.Count -and $f.Count -le 1 -and -not [string]::IsNullOrEmpty($x) -and (Test-Path -LiteralPath $x -PathType Leaf)){$found=@($x)}
    if($found.Count){foreach($l in $found){$q=__ccCopy $rest;$q['LiteralPath']=$l;$q}}else{$q=__ccCopy $Params;$q['Path']=$x;$q}
  }
}
# 맞는 파일이 없는 와일드카드에는 인코딩을 붙일 수 없다 - 원래 cmdlet 이 매개 변수를 모른다고 답한다.
function global:__ccOf($Params){
  $t=if($Params.ContainsKey('LiteralPath')){$Params['LiteralPath']}elseif([Management.Automation.WildcardPattern]::ContainsWildcardCharacters($Params['Path'])){''}else{$Params['Path']}
  __ccInfo $t
}
# 쓰면 잃는 글이 있으면 쓰지 않고 까닭을 오류로 남긴다: 코드 페이지에 없는 글자, 깨진 채로 읽은 글.
function global:__ccFits($Info,$Texts,$Caller,[bool]$Append){
  $m=$null
  if($Info.Bad -eq 2 -and -not $Append){$m='it is neither UTF-8 nor text in the system code page, so what was read from it is not its real text. To replace it on purpose, delete it first.'}
  elseif($Info.Bad -eq 1 -and -not $Append -and @($Texts|?{([string]$_).IndexOf([char]0xFFFD) -ge 0}).Count){$m='the file has damaged bytes and the new text still shows them as U+FFFD, so saving would destroy the original bytes. Write the repaired text without U+FFFD.'}
  elseif($Info.Enc -eq 'Default'){
    try{$enc=__ccAnsi;foreach($t in $Texts){[void]$enc.GetByteCount([string]$t)}}
    catch{
      $c=$_.Exception.InnerException;if(-not $c){$c=$_.Exception}
      $u=if($c.CharUnknownHigh){"$($c.CharUnknownHigh)$($c.CharUnknownLow)"}else{"$($c.CharUnknown)"}
      $m="it is stored in the system code page ($($enc.WebName)), which has no character '$u'. Leave that character out, or first "+$(if($Append){'rewrite the whole file as UTF-8: $t=Get-Content FILE; $t|Set-Content FILE -Encoding UTF8'}else{'convert the file to UTF-8 (add -Encoding UTF8)'})
    }
  }
  if(-not $m){return $true}
  $Caller.WriteError((New-Object Management.Automation.ErrorRecord (New-Object IO.InvalidDataException "Nothing was written to '$($Info.Full)': $m"),'ConnectCodeEncoding','InvalidData',$Info.Full));return $false
}
# 쓰고 난 파일에서 cmdlet 이 붙인 BOM 을 빼고, LF 만 쓰던 파일은 LF 로 되돌린다.
# 바꾼 줄 끝의 수가 쓴 줄 수와 같을 때, 또는 값 안의 CRLF 가 일부러 넣은 것이 아닐 때.
function global:__ccKeep($Info,[long]$Start,[long]$Lines,[bool]$NoBom){
  $lf=$Info.Lf -and ($Lines -gt 0 -or $Info.Any)
  if(-not $Info.Full -or -not ($NoBom -or $lf)){return}
  try{
    $f=New-Object IO.FileInfo $Info.Full;$n=$f.Length-$Start;$ro=$f.IsReadOnly
    if($n -le 0 -or $n -gt 268435456){return}
    $buf=__ccBytes $Info.Full $Start $n
    $skip=if($NoBom -and $Start -eq 0 -and $n -ge 3 -and $buf[0] -eq 239 -and $buf[1] -eq 187 -and $buf[2] -eq 191){3}else{0}
    $one=[Text.Encoding]::GetEncoding(28591);$text=$one.GetString($buf,$skip,$n-$skip);$new=$text
    if($lf){$t=$text.Replace("`r`n","`n");if($Info.Any -or $text.Length-$t.Length -eq $Lines){$new=$t}}
    if(-not $skip -and $new.Length -eq $text.Length){return}
    if($ro){$f.IsReadOnly=$false}
    try{
      $fs=[IO.File]::Open($Info.Full,'Open','Write','Read')
      try{$out=$one.GetBytes($new);$fs.Position=$Start;$fs.Write($out,0,$out.Length);$fs.SetLength($Start+$out.Length)}finally{$fs.Dispose()}
    }finally{if($ro){$f.IsReadOnly=$true}}
  }catch{}
}
function global:Get-Content{
  [CmdletBinding(DefaultParameterSetName='Path')]
  param(
    [Parameter(ParameterSetName='Path',Mandatory,Position=0,ValueFromPipelineByPropertyName)][string[]]$Path,
    [Parameter(ParameterSetName='LiteralPath',Mandatory,ValueFromPipelineByPropertyName)][Alias('PSPath')][string[]]$LiteralPath,
    [long]$ReadCount,[Alias('First','Head')][long]$TotalCount,[Alias('Last')][int]$Tail,[switch]$Raw,[switch]$Wait,[string]$Delimiter,
    [string]$Filter,[string[]]$Include,[string[]]$Exclude,[switch]$Force,[string]$Stream,[pscredential]$Credential,$Encoding)
  process{__ccRead 'Microsoft.PowerShell.Management\Get-Content' $PSBoundParameters $PSCmdlet}
}
# 파이프로 돌린다 - foreach 로 돌리면 사용자의 break·continue 가 그 반복에 걸린다.
function global:__ccRead($Command,$Bound,$Caller){
  Set-StrictMode -Off
  if($Bound.ContainsKey('Encoding') -or $Bound.ContainsKey('Stream')){__ccRun $Command (__ccCopy $Bound) $null $Caller;return}
  @(__ccEach $Bound)|&{process{
    $q=$_;$e=(__ccOf $q).Enc;if($e){$q['Encoding']=$e}
    __ccRun $Command $q $null $Caller
  }}
}
function global:__ccWrite($Command,$Bound,$Items,$Caller,[bool]$Append){
  Set-StrictMode -Off
  $v=$Items.ToArray();$given=$Bound['Encoding']
  if($Bound.ContainsKey('Stream') -or "$given" -eq 'Byte'){$p=__ccCopy $Bound;$p['Value']=$v;__ccRun $Command $p $null $Caller;return}
  $lines=if($Bound['NoNewline']){0}else{$v.Count}
  foreach($q in @(__ccEach $Bound)){
    $i=__ccOf $q;$auto=-not $given -or ($Append -and $i.Own)
    $i.Any=$global:__ccAny -and -not $Caller.MyInvocation.ScriptName
    if($auto){if(-not (__ccFits $i $v $Caller $Append)){continue};if($i.Enc){$q['Encoding']=$i.Enc}}
    $q['Value']=$v
    __ccRun $Command $q $null $Caller|%{$_}
    __ccKeep $i $(if($Append){$i.Len}else{0}) $lines ($auto -and $i.NoBom)
  }
}
# 경로도 파이프로 올 수 있다 - 경로가 바뀔 때마다 모은 것을 쓴다. 아무것도 오지 않으면 원래처럼 파일을 건드리지 않는다.
function global:Set-Content{
  [CmdletBinding(DefaultParameterSetName='Path',SupportsShouldProcess)]
  param(
    [Parameter(ParameterSetName='Path',Mandatory,Position=0,ValueFromPipelineByPropertyName)][string[]]$Path,
    [Parameter(ParameterSetName='LiteralPath',Mandatory,ValueFromPipelineByPropertyName)][Alias('PSPath')][string[]]$LiteralPath,
    [Parameter(Mandatory,Position=1,ValueFromPipeline,ValueFromPipelineByPropertyName)][AllowNull()][AllowEmptyCollection()][AllowEmptyString()][object[]]$Value,
    [switch]$PassThru,[switch]$NoNewline,[switch]$Force,[string]$Filter,[string[]]$Include,[string[]]$Exclude,[string]$Stream,[pscredential]$Credential,$Encoding)
  begin{$items=New-Object Collections.ArrayList;$to=$null;$last=$null;$add=$MyInvocation.MyCommand.Name -like 'Add*';$cmd='Microsoft.PowerShell.Management\'+$(if($add){'Add-Content'}else{'Set-Content'})}
  process{
    $now="$Path|$LiteralPath"
    if($now -ne $last){if($to){__ccWrite $cmd $to $items $PSCmdlet $add;$items.Clear()};$last=$now;$to=__ccCopy $PSBoundParameters @('Value')}
    if($null -ne $Value){foreach($v in $Value){[void]$items.Add($v)}}
  }
  end{if($to){__ccWrite $cmd $to $items $PSCmdlet $add}}
}
${function:global:Add-Content}=${function:Set-Content}
function global:Import-Csv{
  [CmdletBinding(DefaultParameterSetName='Delimiter')]
  param(
    [Parameter(Position=0,ValueFromPipeline,ValueFromPipelineByPropertyName)][string[]]$Path,
    [Parameter(ValueFromPipelineByPropertyName)][Alias('PSPath')][string[]]$LiteralPath,
    [Parameter(ParameterSetName='Delimiter',Position=1)][char]$Delimiter,
    [Parameter(ParameterSetName='UseCulture',Mandatory)][switch]$UseCulture,
    [string[]]$Header,$Encoding)
  process{__ccRead 'Microsoft.PowerShell.Utility\Import-Csv' $PSBoundParameters $PSCmdlet}
}
function global:Export-Csv{
  [CmdletBinding(DefaultParameterSetName='Delimiter',SupportsShouldProcess)]
  param(
    [Parameter(Mandatory,ValueFromPipeline,ValueFromPipelineByPropertyName)][psobject]$InputObject,
    [Parameter(Position=0)][string]$Path,[Alias('PSPath')][string]$LiteralPath,
    [switch]$Force,[switch]$NoClobber,[Alias('NTI')][switch]$NoTypeInformation,[switch]$Append,
    [Parameter(ParameterSetName='Delimiter',Position=1)][char]$Delimiter,
    [Parameter(ParameterSetName='UseCulture')][switch]$UseCulture,$Encoding)
  begin{$items=New-Object Collections.ArrayList}
  process{[void]$items.Add($InputObject)}
  end{
    Set-StrictMode -Off
    $p=@(__ccEach (__ccCopy $PSBoundParameters @('InputObject')))[0]
    $i=__ccOf $p;$auto=-not $Encoding -or ($Append -and $i.Own)
    if($auto -and $i.Enc){
      if(($i.Bad -or $i.Enc -eq 'Default') -and -not (__ccFits $i @($items.ToArray()|ConvertTo-Csv -NoTypeInformation) $PSCmdlet $Append)){return}
      $p['Encoding']=$i.Enc}
    __ccRun 'Microsoft.PowerShell.Utility\Export-Csv' $p $items.ToArray() $PSCmdlet
    $start=if($Append){$i.Len}else{0}
    __ccKeep $i $start ($items.Count+$(if($start){0}elseif($NoTypeInformation){1}else{2})) ($auto -and $i.NoBom)
  }
}
