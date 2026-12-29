package io.github.hrithik028.silas;

/** The computer this phone is paired with. */
final class Pairing {
    final String address;
    final String token;
    /**
     * The fingerprint of the computer's certificate. Null for an https address that an authority vouches for, such as
     * Tailscale Serve, and for a pairing made before Silas encrypted connections, whose address is plain http.
     */
    final String key;

    Pairing(String address, String token, String key) {
        this.address = address;
        this.token = token;
        this.key = key;
    }

    /** Still from before Silas encrypted connections. */
    boolean open() {
        return address.startsWith("http://");
    }
}
