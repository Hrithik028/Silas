package io.github.hrithik028.silas;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class AddressTest {
    @Test
    public void theComputersPairingCodeGivesItsAddressAndCode() {
        Address scanned = Address.parse("http://192.168.1.24:8740/#pair=123456");
        assertEquals("https://192.168.1.24:8740", scanned.base);
        assertEquals("123456", scanned.code);
        assertNull(scanned.key);
        assertTrue(scanned.direct);
        String key = "0123456789abcdef".repeat(4);
        Address named = Address.parse("http://192.168.1.24:8740/?key=" + key + "#pair=123456");
        assertEquals("https://192.168.1.24:8740", named.base);
        assertEquals("123456", named.code);
        assertEquals(key, named.key);
        assertNull(Address.parse("http://192.168.1.24:8740/?key=short#pair=123456").key);
    }

    @Test
    public void onlyAProxysOwnCertificateIsLeftToAnAuthority() {
        for (String direct : new String[] {"10.0.0.5", "https://192.168.1.24:8740", "pc.x.ts.net", "https://pc.x.ts.net:8740", "https://my-pc:9000"}) {
            assertTrue(direct, Address.parse(direct).direct);
        }
        for (String proxied : new String[] {"https://pc.x.ts.net", "https://pc.x.ts.net:8443", "https://silas.example.com", "https://silas.example.com:8740"}) {
            assertFalse(proxied, Address.parse(proxied).direct);
        }
    }

    @Test
    public void aTypedAddressNeedsNoSchemeOrPort() {
        assertEquals("https://192.168.1.24:8740", Address.parse(" 192.168.1.24 ").base);
        assertEquals("https://10.0.0.5:9000", Address.parse("10.0.0.5:9000").base);
        assertEquals("https://my-pc:8740", Address.parse("My-PC").base);
        assertEquals("https://pc.tail1234.ts.net", Address.parse("https://pc.tail1234.ts.net/").base);
        assertNull(Address.parse("10.0.0.5").code);
    }

    @Test
    public void plainHttpStaysOnPrivateNetworks() {
        for (String near : new String[] {"10.1.2.3", "172.16.0.1", "172.31.9.9", "192.168.0.2", "100.64.0.1", "100.127.1.1", "pc.local", "pc.x.ts.net"}) {
            assertTrue(near, Address.isPrivate(near));
        }
        for (String far : new String[] {"8.8.8.8", "172.32.0.1", "100.128.0.1", "192.169.0.1", "example.com", "300.1.1.1", "3232235777"}) {
            assertFalse(far, Address.isPrivate(far));
            assertThrows(far, IllegalArgumentException.class, () -> Address.parse("http://" + far));
        }
    }

    @Test
    public void otherTextIsRefused() {
        for (String text : new String[] {"", "hello there", "ftp://10.0.0.1", "http://me@10.0.0.1", "WIFI:S:home;;", "javascript:alert(1)"}) {
            assertThrows(text, IllegalArgumentException.class, () -> Address.parse(text));
        }
    }

    @Test
    public void onlyARoutersAddressIsLookedForAgain() {
        assertEquals(8740, Address.lanPort("https://192.168.1.24:8740"));
        assertEquals(-1, Address.lanPort("https://pc.tail1234.ts.net"));
        assertEquals(-1, Address.lanPort("https://my-pc:8740"));
    }
}
