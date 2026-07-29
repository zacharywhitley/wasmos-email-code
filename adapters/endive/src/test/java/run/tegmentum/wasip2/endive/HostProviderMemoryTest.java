package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Nested;
import org.junit.jupiter.api.Test;

/**
 * Round-trip proofs for {@link HostProviderMemory} and its {@link StringEncoding} companion.
 *
 * <p>Covers:
 *
 * <ul>
 *   <li>Field-preservation under construction + accessor round-trip.
 *   <li>SPI-shape round-trip ({@code toSpi} then {@link HostProviderMemory#fromSpi})
 *       reconstructs an equal instance.
 *   <li>{@link StringEncoding} wire-tag matches the raw-extern
 *       {@code wasmcm_host_provider_attach_memory} contract (0=utf8, 1=utf16, 2=latin1+utf16).
 *   <li>{@link StringEncoding#fromSpi} handles all three variant classes and rejects
 *       unknown implementations with a clean diagnostic.
 *   <li>Defensive-arg checks reject nulls at the wasi-rs POJO layer, keeping the SPI
 *       surface single-source of truth for shape but wasi-rs-side ergonomic for callers.
 * </ul>
 */
@DisplayName("HostProviderMemory + StringEncoding POJO round-trip")
final class HostProviderMemoryTest {

  @Test
  @DisplayName("construction preserves fields verbatim")
  void construction_preservesFields() {
    HostProviderMemory mem =
        new HostProviderMemory(0x1234_5678_9ABC_DEF0L, 0x0FED_CBA9_8765_4321L, StringEncoding.UTF8);
    assertEquals(0x1234_5678_9ABC_DEF0L, mem.memory());
    assertEquals(0x0FED_CBA9_8765_4321L, mem.realloc());
    assertSame(StringEncoding.UTF8, mem.stringEncoding());
  }

  @Test
  @DisplayName("toSpi round-trips through fromSpi")
  void toSpi_roundTrips() {
    HostProviderMemory original =
        new HostProviderMemory(42L, 7L, StringEncoding.LATIN1_OR_UTF16);
    ai.tegmentum.wasmos.embedder.generated.HostProviderMemory spi = original.toSpi();
    assertNotNull(spi);
    assertEquals(42L, spi.memory());
    assertEquals(7L, spi.realloc());
    assertTrue(
        spi.stringEncoding()
            instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Latin1OrUtf16);

    HostProviderMemory back = HostProviderMemory.fromSpi(spi);
    assertEquals(original, back, "fromSpi(toSpi(x)) must equal x");
    assertEquals(original.hashCode(), back.hashCode());
  }

  @Test
  @DisplayName("equality + hashCode match on identical fields; differ on any change")
  void equalityAndHashCode() {
    HostProviderMemory a = new HostProviderMemory(1L, 2L, StringEncoding.UTF8);
    HostProviderMemory b = new HostProviderMemory(1L, 2L, StringEncoding.UTF8);
    assertEquals(a, b);
    assertEquals(a.hashCode(), b.hashCode());

    assertNotEquals(a, new HostProviderMemory(9L, 2L, StringEncoding.UTF8));
    assertNotEquals(a, new HostProviderMemory(1L, 9L, StringEncoding.UTF8));
    assertNotEquals(a, new HostProviderMemory(1L, 2L, StringEncoding.UTF16));
  }

  @Test
  @DisplayName("constructor rejects null stringEncoding with NPE")
  void construction_rejectsNullEncoding() {
    assertThrows(
        NullPointerException.class,
        () -> new HostProviderMemory(0L, 0L, null),
        "null stringEncoding must fail loudly at construction");
  }

  @Test
  @DisplayName("fromSpi rejects null")
  void fromSpi_rejectsNull() {
    assertThrows(IllegalArgumentException.class, () -> HostProviderMemory.fromSpi(null));
  }

  @Test
  @DisplayName("toString includes hex-encoded handles")
  void toString_isReadable() {
    HostProviderMemory mem = new HostProviderMemory(0xABCDL, 0x1234L, StringEncoding.UTF8);
    String s = mem.toString();
    assertTrue(s.contains("abcd"), () -> "toString should hex-encode memory: " + s);
    assertTrue(s.contains("1234"), () -> "toString should hex-encode realloc: " + s);
    assertTrue(s.contains("UTF8"), () -> "toString should render encoding: " + s);
  }

  @Nested
  @DisplayName("StringEncoding")
  final class StringEncodingCases {

    @Test
    @DisplayName("wireTag matches wasmcm_host_provider_attach_memory contract (0/1/2)")
    void wireTag_matchesExternContract() {
      assertEquals(0, StringEncoding.UTF8.wireTag());
      assertEquals(1, StringEncoding.UTF16.wireTag());
      assertEquals(2, StringEncoding.LATIN1_OR_UTF16.wireTag());
    }

    @Test
    @DisplayName("fromWireTag round-trips wireTag")
    void fromWireTag_roundTrips() {
      for (StringEncoding se : StringEncoding.values()) {
        assertSame(se, StringEncoding.fromWireTag(se.wireTag()));
      }
    }

    @Test
    @DisplayName("fromWireTag returns null on out-of-range")
    void fromWireTag_rejectsOutOfRange() {
      assertNull(StringEncoding.fromWireTag(-1));
      assertNull(StringEncoding.fromWireTag(3));
      assertNull(StringEncoding.fromWireTag(Integer.MAX_VALUE));
    }

    @Test
    @DisplayName("toSpi + fromSpi round-trip through all three variants")
    void toSpi_fromSpi_roundTrip() {
      for (StringEncoding se : StringEncoding.values()) {
        ai.tegmentum.wasmos.embedder.generated.StringEncoding spi = se.toSpi();
        assertNotNull(spi);
        assertSame(se, StringEncoding.fromSpi(spi));
      }
    }

    @Test
    @DisplayName("fromSpi rejects null with IllegalArgumentException")
    void fromSpi_rejectsNull() {
      assertThrows(IllegalArgumentException.class, () -> StringEncoding.fromSpi(null));
    }

    @Test
    @DisplayName("fromSpi rejects a third-party SPI implementation")
    void fromSpi_rejectsUnknownImpl() {
      ai.tegmentum.wasmos.embedder.generated.StringEncoding fake =
          new ai.tegmentum.wasmos.embedder.generated.StringEncoding() {};
      IllegalArgumentException e =
          assertThrows(IllegalArgumentException.class, () -> StringEncoding.fromSpi(fake));
      assertTrue(
          e.getMessage().contains("unknown SPI StringEncoding implementation"),
          () -> "diagnostic should identify the offending impl: " + e.getMessage());
    }
  }
}
