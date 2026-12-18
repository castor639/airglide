namespace Airglide;

// The Linux half of the client: saved keys come from the desktop keyring.
sealed partial class Provider
{
    static Provider() { ReadKey = Keyring.Read; }
}
