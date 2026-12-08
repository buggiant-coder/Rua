import {
  forwardRef,
  useImperativeHandle,
  useRef,
  useState,
  type InputHTMLAttributes,
} from "react";
import { Eye, EyeOff, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import "./text-input.css";

interface TextInputProps extends InputHTMLAttributes<HTMLInputElement> {
  allowClear?: boolean;
  clearLabel?: string;
  onClear?: () => void;
  /** Adds an accessible show/hide toggle for `type="password"` inputs. */
  revealable?: boolean;
}

export default forwardRef<HTMLInputElement, TextInputProps>(function TextInput(
  {
    autoComplete = "off",
    autoCapitalize = "off",
    autoCorrect = "off",
    spellCheck = false,
    allowClear = false,
    className,
    clearLabel = "Clear",
    defaultValue,
    onChange,
    onClear,
    revealable = false,
    type,
    value,
    ...props
  },
  ref,
) {
  const inputRef = useRef<HTMLInputElement>(null);
  const { t } = useTranslation();
  const [uncontrolledValue, setUncontrolledValue] = useState(
    defaultValue ?? "",
  );
  const [revealed, setRevealed] = useState(false);
  const currentValue = value === undefined ? uncontrolledValue : value;
  const hasValue = String(currentValue).length > 0;
  const canReveal = revealable && type === "password";
  const resolvedType = canReveal ? (revealed ? "text" : "password") : type;
  const controlsDisabled = props.disabled || props.readOnly;
  const showClear = allowClear && hasValue && !controlsDisabled;

  useImperativeHandle(ref, () => inputRef.current as HTMLInputElement);

  if (!allowClear && !canReveal) {
    return (
      <input
        ref={inputRef}
        className={`rua-input${className ? ` ${className}` : ""}`}
        type={type}
        defaultValue={defaultValue}
        value={value}
        onChange={onChange}
        autoComplete={autoComplete}
        autoCapitalize={autoCapitalize}
        autoCorrect={autoCorrect}
        spellCheck={spellCheck}
        {...props}
      />
    );
  }

  const input = (
    <input
      ref={inputRef}
      className={`rua-input${className ? ` ${className}` : ""}`}
      type={resolvedType}
      value={currentValue}
      onChange={(event) => {
        if (value === undefined) setUncontrolledValue(event.target.value);
        onChange?.(event);
      }}
      autoComplete={autoComplete}
      autoCapitalize={autoCapitalize}
      autoCorrect={autoCorrect}
      spellCheck={spellCheck}
      {...props}
    />
  );

  const wrapperClassName = [
    "rua-input-clearable",
    showClear ? "has-clear" : "",
    canReveal ? "has-reveal" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <span className={wrapperClassName}>
      {input}
      {showClear && (
        <button
          type="button"
          className="rua-input-clear"
          aria-label={clearLabel}
          onClick={() => {
            if (value === undefined) setUncontrolledValue("");
            onClear?.();
            inputRef.current?.focus();
          }}
        >
          <X size={14} aria-hidden="true" />
        </button>
      )}
      {canReveal && !controlsDisabled && (
        <button
          type="button"
          className="rua-input-reveal"
          aria-label={
            revealed
              ? t("deviceSync.hidePasswordLabel", "Hide password")
              : t("deviceSync.showPassword", "Show password")
          }
          aria-pressed={revealed}
          onClick={() => {
            setRevealed((current) => !current);
            inputRef.current?.focus();
          }}
        >
          {revealed ? (
            <EyeOff size={14} aria-hidden="true" />
          ) : (
            <Eye size={14} aria-hidden="true" />
          )}
        </button>
      )}
    </span>
  );
});

export type { TextInputProps };
