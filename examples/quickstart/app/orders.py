from app.http import http_get as fetch_json


def load_order(order_id: str):
    return fetch_json(f"https://api.example.com/orders/{order_id}")
