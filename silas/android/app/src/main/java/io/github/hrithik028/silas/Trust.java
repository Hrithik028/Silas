package io.github.hrithik028.silas;

import java.io.IOException;
import java.net.HttpURLConnection;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/**
 * Trusts the computer's own certificate by its SHA-256 fingerprint. No authority vouches for a computer at home.
 * Security invariant: with a fingerprint, any other certificate ends the connection before anything is sent. Without
 * one the certificate is only noted, so nothing secret may be sent until {@link #seen} is proven.
 */
final class Trust implements X509TrustManager {
    /** The computer showed another certificate than the one this phone trusts. */
    static final class Changed extends CertificateException {
        Changed() {
            super("another certificate");
        }
    }

    private static Trust last;

    private final String fingerprint;
    private final SSLSocketFactory sockets;
    volatile String seen;

    private Trust(String fingerprint) {
        this.fingerprint = fingerprint;
        try {
            SSLContext context = SSLContext.getInstance("TLS");
            context.init(null, new TrustManager[] {this}, null);
            sockets = context.getSocketFactory();
        } catch (GeneralSecurityException error) {
            throw new IllegalStateException(error);
        }
    }

    /** Notes the certificate of whoever answers. */
    static Trust anyone() {
        return new Trust(null);
    }

    /** The same object for the same fingerprint, so later connections resume the first one's session. */
    static synchronized Trust only(String fingerprint) {
        if (last == null || !last.fingerprint.equals(fingerprint)) last = new Trust(fingerprint);
        return last;
    }

    void secure(HttpURLConnection connection) throws IOException {
        if (!(connection instanceof HttpsURLConnection)) throw new IOException("not encrypted");
        HttpsURLConnection secure = (HttpsURLConnection) connection;
        secure.setSSLSocketFactory(sockets);
        // The fingerprint names the computer; its address changes.
        secure.setHostnameVerifier((host, session) -> true);
    }

    @Override
    public void checkServerTrusted(X509Certificate[] chain, String type) throws CertificateException {
        if (chain == null || chain.length == 0) throw new CertificateException("no certificate");
        String shown;
        try {
            shown = Computer.hex(MessageDigest.getInstance("SHA-256").digest(chain[0].getEncoded()));
        } catch (GeneralSecurityException error) {
            throw new CertificateException(error);
        }
        if (fingerprint != null && !fingerprint.equals(shown)) throw new Changed();
        seen = shown;
    }

    @Override
    public void checkClientTrusted(X509Certificate[] chain, String type) throws CertificateException {
        throw new CertificateException("this phone is never a server");
    }

    @Override
    public X509Certificate[] getAcceptedIssuers() {
        return new X509Certificate[0];
    }

    static boolean changed(Throwable error) {
        for (Throwable cause = error; cause != null; cause = cause.getCause()) {
            if (cause instanceof Changed) return true;
        }
        return false;
    }
}
