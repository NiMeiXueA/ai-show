Set WshShell = CreateObject("WScript.Shell")
Set FSO = CreateObject("Scripting.FileSystemObject")
AppDir = FSO.GetParentFolderName(WScript.ScriptFullName)
WshShell.CurrentDirectory = AppDir
RustExe = AppDir & "\cc-pet-rs\target\release\cc-pet.exe"
If FSO.FileExists(RustExe) Then
  WshShell.Run """" & RustExe & """", 0, False
Else
  WshShell.Run "node """ & AppDir & "\src\main\main.js""", 0, False
End If
