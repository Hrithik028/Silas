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
        assertEquals("http://192.168.1.24:8740", scanned.base);
        assertEquals("123456", scanned.code);
    }

    @Test
    public void aTypedAddressNeedsNoSchemeOrPort() {
        assertEquals("http://192.168.1.24:8740", Address.parse(" 192.168.1.24 ").base);
        assertEquals("http://10.0.0.5:9000", Address.parse("10.0.0.5:9000").base);
        assertEquals("http://my-pc:8740", Address.parse("My-PC").base);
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
        assertEquals(8740, Address.lanPort("http://192.168.1.24:8740"));
        assertEquals(-1, Address.lanPort("https://pc.tail1234.ts.net"));
        assertEquals(-1, Address.lanPort("http://my-pc:8740"));
    }
}
