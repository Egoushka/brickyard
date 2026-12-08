namespace Fixtures;

/// <summary>Sends transactional e-mail through SMTP.</summary>
public class Mailer
{
    /// <summary>Queue a password reset message for a user.</summary>
    public void SendPasswordReset(string email, string link) { }

    public int CountPendingMessages() => 0;
}
