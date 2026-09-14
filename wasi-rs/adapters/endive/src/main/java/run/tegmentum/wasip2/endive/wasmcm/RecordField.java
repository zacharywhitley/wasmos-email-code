package run.tegmentum.wasip2.endive.wasmcm;

import java.util.Objects;

/**
 * A single field of a {@link ComponentValue.Record}: a name paired with the field value. Record
 * fields are order-preserving on the wire ({@code wasmcm-runtime-guest::codec} writes each {@code
 * (name, value)} pair in declaration order), so consumers building or interpreting a record value
 * must respect list order rather than relying on set semantics.
 */
public final class RecordField {

  private final String name;
  private final ComponentValue value;

  public RecordField(String name, ComponentValue value) {
    this.name = Objects.requireNonNull(name, "name");
    this.value = Objects.requireNonNull(value, "value");
  }

  public String name() {
    return name;
  }

  public ComponentValue value() {
    return value;
  }

  @Override
  public boolean equals(Object o) {
    if (this == o) {
      return true;
    }
    if (!(o instanceof RecordField)) {
      return false;
    }
    RecordField other = (RecordField) o;
    return name.equals(other.name) && value.equals(other.value);
  }

  @Override
  public int hashCode() {
    return Objects.hash(name, value);
  }

  @Override
  public String toString() {
    return name + "=" + value;
  }
}
