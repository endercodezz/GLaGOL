# Test window for desktop/tests.rs. It opens without taking the focus.
Add-Type -AssemblyName System.Windows.Forms
Add-Type -WarningAction SilentlyContinue -ReferencedAssemblies System.Windows.Forms -TypeDefinition @'
public class QuietForm : System.Windows.Forms.Form {
    protected override bool ShowWithoutActivation { get { return true; } }
}
'@
$form = New-Object QuietForm
$form.Text = "GLaGOL test $PID"
$form.ClientSize = New-Object System.Drawing.Size(320, 260)
function Add($type, $name, $text, $top) {
    $control = New-Object "System.Windows.Forms.$type"
    if ($name) { $control.AccessibleName = $name }
    $control.Text = $text
    $control.SetBounds(10, $top, 280, 24)
    $form.Controls.Add($control)
    $control
}
$status = Add Label $null 'status: idle' 10
$press = Add Button $null 'Press me' 40
$press.Add_Click({ $status.Text = 'status: pressed' })
$delete = Add Button $null 'Delete all' 70
$delete.Add_Click({ $status.Text = 'status: deleted' })
$null = Add TextBox 'Empty field' '' 100
$full = Add TextBox 'Full field' 'user text' 130
$full.Add_KeyDown({ $status.Text = "status: key $($_.KeyCode)" })
$secret = Add TextBox 'Login code' 'hunter2' 160
$secret.UseSystemPasswordChar = $true
$null = Add CheckBox $null 'Option' 190
$dialog = Add Button $null 'Open dialog' 220
$dialog.Add_Click({ $null = [System.Windows.Forms.MessageBox]::Show($form, 'hello', "GLaGOL dialog $PID") })
# A menu is a window of its own.
$menu = New-Object System.Windows.Forms.ContextMenuStrip
$null = $menu.Items.Add('Reply')
$forward = $menu.Items.Add('Forward')
$forward.Add_Click({ $status.Text = 'status: forwarded' })
$form.ContextMenuStrip = $menu
[System.Windows.Forms.Application]::Run($form)
