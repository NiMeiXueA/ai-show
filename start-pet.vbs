Set WshShell = CreateObject("WScript.Shell")
Set FSO = CreateObject("Scripting.FileSystemObject")
AppDir = FSO.GetParentFolderName(WScript.ScriptFullName)
WshShell.CurrentDirectory = AppDir
RustExe = AppDir & "\cc-pet-rs\target\release\cc-pet.exe"
If FSO.FileExists(RustExe) Then
  WshShell.Run """" & RustExe & """", 0, False
Else
  MsgBox "cc-pet.exe not found. Build it first:" & vbCrLf & vbCrLf & _
    "cargo build --release --manifest-path cc-pet-rs\Cargo.toml", vbExclamation, "cc-pet"
End If
