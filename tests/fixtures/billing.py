import time


def retry_with_backoff(call, attempts):
    """Call again after a growing pause until it succeeds."""
    delay = 0.1
    for _ in range(attempts):
        try:
            return call()
        except OSError:
            time.sleep(delay)
            delay *= 2
    return call()


def invoice_total(lines, tax_rate):
    subtotal = sum(l.price * l.qty for l in lines)
    return round(subtotal * (1 + tax_rate), 2)


def sum_order_lines(items, vat):
    subtotal = sum(i.price * i.qty for i in items)
    return round(subtotal * (1 + vat), 2)


class Ledger:
    def post_entry(self, account, amount):
        self.entries.append((account, amount))
