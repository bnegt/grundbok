from django.urls import path

from . import views

app_name = "grundbok"

urlpatterns = [
    path("", views.IncomeStatement.as_view(), name="index"),
    path("income-statement/", views.IncomeStatement.as_view(), name="income_statement"),
    path("balance-sheet/", views.BalanceSheet.as_view(), name="balance_sheet"),
    path("general-ledger/", views.GeneralLedger.as_view(), name="general_ledger"),
]
